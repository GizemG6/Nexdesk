//! Viewer modu: Host'a bağlanır, gelen kareleri arayüze iletir ve
//! arayüzden gelen fare/klavye olaylarını Host'a gönderir.

use crate::protocol::*;
use std::time::Duration;
use tauri::{ipc::Channel, ipc::InvokeResponseBody, AppHandle, Emitter};
use tokio::{net::TcpStream, sync::mpsc};

pub struct ViewerConn {
    pub input_tx: mpsc::UnboundedSender<InputEvent>,
    pub task: tauri::async_runtime::JoinHandle<()>,
}

/// "192.168.1.5" → "192.168.1.5:7070"; port verilmişse olduğu gibi bırakır.
fn with_default_port(addr: &str) -> String {
    let addr = addr.trim();
    if addr.contains(':') { addr.to_string() } else { format!("{addr}:{DEFAULT_PORT}") }
}

pub async fn connect(
    address: &str,
    password: &str,
    frames: Channel<InvokeResponseBody>,
    app: AppHandle,
) -> Result<ViewerConn, String> {
    let addr = with_default_port(address);
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("{addr} adresine bağlanılamadı (zaman aşımı)"))?
        .map_err(|e| format!("{addr} adresine bağlanılamadı: {e}"))?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    let (mut rd, mut wr) = stream.into_split();

    // --- Kimlik doğrulama ---
    let challenge = match read_message(&mut rd).await.map_err(|e| e.to_string())? {
        Message::Challenge(c) => c,
        _ => return Err("Beklenmeyen yanıt (Nexdesk Host değil mi?)".into()),
    };
    write_message(&mut wr, &Message::Auth(auth_response(password, &challenge)))
        .await
        .map_err(|e| e.to_string())?;
    match read_message(&mut rd).await.map_err(|e| e.to_string())? {
        Message::AuthResult(true) => {}
        Message::AuthResult(false) => return Err("Parola yanlış".into()),
        _ => return Err("Beklenmeyen yanıt".into()),
    }

    // --- Oturum ---
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<InputEvent>();

    let task = tauri::async_runtime::spawn(async move {
        let reader = async {
            loop {
                if let Message::Frame(frame) = read_message(&mut rd).await? {
                    // Ham baytlar (imleç başlığı + jpeg) arayüze doğrudan gider.
                    if frames.send(InvokeResponseBody::Raw(frame)).is_err() {
                        return Err(std::io::Error::other("arayüz kanalı kapandı"));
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
