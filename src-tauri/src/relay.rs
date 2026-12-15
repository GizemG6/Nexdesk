//! Connections through the relay server (for computers on different networks).
//!
//! The relay only joins the two TCP connections; the TLS + SPAKE2 handshake in
//! host.rs / viewer.rs then runs end to end over the joined stream, exactly as on
//! the LAN.

use crate::host::Incoming;
use crate::identity::Identity;
use crate::relay_proto::*;
use serde::Serialize;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const PING_INTERVAL: Duration = Duration::from_secs(20);
/// No Pong (or anything else) for this long means the relay is gone.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const RETRY_DELAY: Duration = Duration::from_secs(10);
/// The relay waits up to 15 s for the host; give it a little more.
const PAIR_TIMEOUT: Duration = Duration::from_secs(20);

/// Shown as the peer in the host status (the host does not see the viewer's address).
const RELAY_PEER: &str = "İnternetten bir bilgisayar";

#[derive(Serialize, Clone)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RelayStatus {
    Connecting,
    Online,
    Offline { error: String },
}

/// "relay.example.com" → "relay.example.com:7071"; keeps an explicit port.
fn with_default_port(addr: &str) -> String {
    let addr = addr.trim();
    if addr.contains(':') { addr.to_string() } else { format!("{addr}:{DEFAULT_RELAY_PORT}") }
}

async fn connect_relay(relay: &str) -> Result<TcpStream, String> {
    let addr = with_default_port(relay);
    let stream = timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| format!("Relay sunucusuna ({addr}) bağlanılamadı: zaman aşımı"))?
        .map_err(|e| format!("Relay sunucusuna ({addr}) bağlanılamadı: {e}"))?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    Ok(stream)
}

fn relay_error_message(e: RelayError) -> String {
    match e {
        RelayError::IdTaken => "Bu kimlik başka bir cihazda kullanılıyor",
        RelayError::NotFound => "Bu kimlikle çevrimiçi bir bilgisayar yok",
        RelayError::Timeout => "Karşı bilgisayar yanıt vermedi",
        RelayError::RateLimited => "Çok fazla deneme yapıldı, biraz bekleyip tekrar dene",
        RelayError::BadRequest => "Relay isteği reddetti",
    }
    .to_string()
}

// ---------------------------------------------------------------------------
// Host side
// ---------------------------------------------------------------------------

/// Keeps this host registered on the relay, reconnecting whenever the
/// connection drops. Viewers arriving through the relay are pushed to `incoming`.
pub async fn host_link(relay: String, identity: Identity, incoming: mpsc::Sender<Incoming>, app: AppHandle) {
    loop {
        let _ = app.emit("relay-status", RelayStatus::Connecting);
        let error = match host_session(&relay, &identity, &incoming, &app).await {
            Ok(()) => "Relay bağlantıyı kapattı".to_string(),
            Err(e) => e,
        };
        eprintln!("[relay] {error}");
        let _ = app.emit("relay-status", RelayStatus::Offline { error });
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

async fn host_session(
    relay: &str,
    identity: &Identity,
    incoming: &mpsc::Sender<Incoming>,
    app: &AppHandle,
) -> Result<(), String> {
    let mut stream = connect_relay(relay).await?;
    let lost = |e: std::io::Error| format!("Relay bağlantısı koptu: {e}");

    write_hello(&mut stream, &Hello::Register { id: identity.id, secret: identity.secret })
        .await
        .map_err(lost)?;
    match timeout(CONNECT_TIMEOUT, read_packet(&mut stream)).await {
        Ok(Ok(Packet::Registered)) => {}
        Ok(Ok(Packet::Error(e))) => return Err(relay_error_message(e)),
        Ok(Ok(_)) => return Err("Relay beklenmeyen yanıt verdi".into()),
        Ok(Err(e)) => return Err(lost(e)),
        Err(_) => return Err("Relay yanıt vermedi".into()),
    }
    let _ = app.emit("relay-status", RelayStatus::Online);

    let (mut rd, mut wr) = stream.into_split();

    // Keep-alive: also keeps the router's NAT mapping for this connection open.
    let pinger = async {
        loop {
            tokio::time::sleep(PING_INTERVAL).await;
            write_packet(&mut wr, &Packet::Ping).await.map_err(lost)?;
        }
    };

    let reader = async {
        loop {
            let packet = timeout(READ_TIMEOUT, read_packet(&mut rd))
                .await
                .map_err(|_| "Relay yanıt vermiyor".to_string())?
                .map_err(lost)?;
            match packet {
                Packet::Pong => {}
                Packet::Incoming(token) => {
                    // A viewer is waiting: open the data connection it will be joined with.
                    let relay = relay.to_string();
                    let incoming = incoming.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Err(e) = open_data_connection(&relay, token, &incoming).await {
                            eprintln!("[relay] data connection failed: {e}");
                        }
                    });
                }
                other => return Err(format!("Relay beklenmeyen mesaj gönderdi: {other:?}")),
            }
        }
    };

    tokio::select! {
        r = pinger => r,
        r = reader => r,
    }
}

async fn open_data_connection(relay: &str, token: u64, incoming: &mpsc::Sender<Incoming>) -> Result<(), String> {
    let mut stream = connect_relay(relay).await?;
    write_hello(&mut stream, &Hello::Accept { token }).await.map_err(|e| e.to_string())?;
    // From here on the stream is a plain pipe to the viewer.
    incoming
        .send(Incoming { stream, peer: RELAY_PEER.to_string() })
        .await
        .map_err(|_| "host stopped".to_string())
}

// ---------------------------------------------------------------------------
// Viewer side
// ---------------------------------------------------------------------------

/// Asks the relay for the host with this ID; returns the joined stream.
pub async fn viewer_connect(relay: &str, id: u64) -> Result<TcpStream, String> {
    let relay = relay.trim();
    if relay.is_empty() {
        return Err("Kimlikle bağlanmak için Gelişmiş ayarlardan relay sunucusunu gir".into());
    }
    let mut stream = connect_relay(relay).await?;
    write_hello(&mut stream, &Hello::Connect { id })
        .await
        .map_err(|e| format!("Relay bağlantısı koptu: {e}"))?;
    match timeout(PAIR_TIMEOUT, read_packet(&mut stream)).await {
        Ok(Ok(Packet::Paired)) => Ok(stream),
        Ok(Ok(Packet::Error(e))) => Err(relay_error_message(e)),
        Ok(Ok(_)) => Err("Relay beklenmeyen yanıt verdi".into()),
        Ok(Err(e)) => Err(format!("Relay bağlantısı koptu: {e}")),
        Err(_) => Err("Relay yanıt vermedi".into()),
    }
}
