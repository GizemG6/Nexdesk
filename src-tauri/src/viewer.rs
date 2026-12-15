//! Viewer mode: connects to a Host (directly or through the relay), forwards
//! incoming frames to the UI and sends mouse/keyboard events from the UI to the Host.

use crate::protocol::*;
use crate::secure::{self, Pake};
use crate::{identity, relay};
use std::time::Duration;
use tauri::{ipc::Channel, ipc::InvokeResponseBody, AppHandle, Emitter};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::{net::TcpStream, sync::mpsc};

pub struct ViewerConn {
    pub input_tx: mpsc::UnboundedSender<InputEvent>,
    pub task: tauri::async_runtime::JoinHandle<()>,
}

/// "192.168.1.5" → "192.168.1.5:7070"; leaves the address unchanged if it has a port.
fn with_default_port(addr: &str) -> String {
    let addr = addr.trim();
    if addr.contains(':') { addr.to_string() } else { format!("{addr}:{DEFAULT_PORT}") }
}

type TlsStream = tokio_rustls::client::TlsStream<TcpStream>;
type Halves = (ReadHalf<TlsStream>, WriteHalf<TlsStream>);

async fn connect_direct(address: &str) -> Result<TcpStream, String> {
    let addr = with_default_port(address);
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("{addr} adresine bağlanılamadı (zaman aşımı)"))?
        .map_err(|e| format!("{addr} adresine bağlanılamadı: {e}"))?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Sets up TLS, then performs mutual authentication with SPAKE2 + channel binding.
async fn handshake(stream: TcpStream, password: &str) -> Result<Halves, String> {
    let tls = secure::viewer_tls()?
        .connect(secure::server_name(), stream)
        .await
        .map_err(|e| format!("Güvenli bağlantı kurulamadı (Nexdesk Host değil mi?): {e}"))?;
    // The certificate the Host presented to us. If someone is in the middle, this is
    // their certificate and the confirmations below will not match.
    let fp = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(secure::fingerprint)
        .ok_or("Host sertifika göndermedi")?;
    let (mut rd, mut wr) = tokio::io::split(tls);
    let io_err = |e: std::io::Error| format!("Bağlantı hatası: {e}");

    let (pake, viewer_msg) = Pake::start_viewer(password);
    write_message(&mut wr, &Message::Pake(viewer_msg)).await.map_err(io_err)?;
    let Message::Pake(host_msg) = read_message_limited(&mut rd, MAX_HANDSHAKE_LEN).await.map_err(io_err)? else {
        return Err("Beklenmeyen yanıt".into());
    };
    let key = pake.finish(&host_msg)?;

    write_message(&mut wr, &Message::Confirm(key.viewer_confirm(&fp))).await.map_err(io_err)?;
    match read_message_limited(&mut rd, MAX_HANDSHAKE_LEN).await {
        Ok(Message::Confirm(tag)) if key.verify_host_confirm(&fp, &tag) => Ok((rd, wr)),
        Ok(Message::Confirm(_)) => Err("Host kimliği doğrulanamadı — bağlantı güvenli değil!".into()),
        // On a wrong password the Host sends AuthResult(false) and closes the connection.
        Ok(Message::AuthResult(false)) | Err(_) => Err("Parola yanlış".into()),
        Ok(_) => Err("Beklenmeyen yanıt".into()),
    }
}

/// Connects to `target`: a 9-digit device ID goes through the relay, anything
/// else is treated as a LAN address.
pub async fn connect(
    target: &str,
    password: &str,
    relay: &str,
    frames: Channel<InvokeResponseBody>,
    app: AppHandle,
) -> Result<ViewerConn, String> {
    let stream = match identity::parse_id(target) {
        Some(id) => relay::viewer_connect(relay, id).await?,
        None => connect_direct(target).await?,
    };

    // One time limit for the whole handshake (TLS + authentication).
    let (mut rd, mut wr) = tokio::time::timeout(Duration::from_secs(10), handshake(stream, password))
        .await
        .map_err(|_| "Doğrulama zaman aşımına uğradı".to_string())??;

    // --- Session ---
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<InputEvent>();

    let task = tauri::async_runtime::spawn(async move {
        let reader = async {
            loop {
                if let Message::Frame(frame) = read_message(&mut rd).await? {
                    // Raw bytes (cursor header + jpeg) go straight to the UI.
                    if frames.send(InvokeResponseBody::Raw(frame)).is_err() {
                        return Err(std::io::Error::other("UI channel closed"));
                    }
                }
            }
        };
        let writer = async {
            while let Some(ev) = input_rx.recv().await {
                write_message(&mut wr, &Message::Input(ev)).await?;
            }
            Ok::<(), std::io::Error>(())
        };
        let reason = match tokio::select! { r = reader => r, w = writer => w } {
            Ok(()) => "Bağlantı kapatıldı".to_string(),
            Err(e) => format!("Bağlantı koptu: {e}"),
        };
        let _ = app.emit("viewer-closed", reason);
    });

    Ok(ViewerConn { input_tx, task })
}
