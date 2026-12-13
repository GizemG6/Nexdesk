//! Host modu: bir TCP portunu dinler, bağlanan Viewer'ı parolayla doğrular,
//! ekran görüntülerini gönderir ve gelen fare/klavye olaylarını uygular.

use crate::{capture, input, protocol::*};
use serde::Serialize;
use std::{io, net::SocketAddr, time::Duration};
use tauri::{AppHandle, Emitter};
use tokio::net::{TcpListener, TcpStream};

/// En fazla bu kadar fps gönder (CPU'yu boşuna yakmamak için).
const MAX_FPS: u64 = 30;
const JPEG_QUALITY: u8 = 60;

#[derive(Serialize, Clone)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HostStatus {
    Waiting,
    Connected { peer: String },
    AuthFailed { peer: String },
    Disconnected { peer: String, reason: String },
}

fn emit(app: &AppHandle, status: HostStatus) {
    let _ = app.emit("host-status", status);
}

/// Portu açar. Hata (ör. port kullanımda) burada döner ki arayüz gösterebilsin.
pub async fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(("0.0.0.0", port)).await
}

/// Bağlantıları sırayla kabul eder; aynı anda tek Viewer'a hizmet verir.
pub async fn serve(listener: TcpListener, password: String, app: AppHandle) {
    emit(&app, HostStatus::Waiting);
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                eprintln!("[host] accept hatası: {e}");
                continue;
            }
        };
        let peer_s = peer.to_string();
        let reason = match handle_client(stream, peer, &password, &app).await {
            Ok(()) => "bağlantı kapandı".to_string(),
            Err(e) => e.to_string(),
        };
        emit(&app, HostStatus::Disconnected { peer: peer_s, reason });
        emit(&app, HostStatus::Waiting);
    }
}

async fn handle_client(stream: TcpStream, peer: SocketAddr, password: &str, app: &AppHandle) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let (mut rd, mut wr) = stream.into_split();

    // --- Kimlik doğrulama ---
    let challenge: [u8; 32] = rand::random();
    write_message(&mut wr, &Message::Challenge(challenge)).await?;
    let ok = match tokio::time::timeout(Duration::from_secs(10), read_message(&mut rd)).await {
        Ok(Ok(Message::Auth(resp))) => verify_auth(password, &challenge, &resp),
        Ok(Ok(_)) => false,
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "doğrulama zaman aşımı")),
    };
    write_message(&mut wr, &Message::AuthResult(ok)).await?;
    if !ok {
        emit(app, HostStatus::AuthFailed { peer: peer.to_string() });
        // Kaba kuvvet denemelerini yavaşlat.
        tokio::time::sleep(Duration::from_secs(2)).await;
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "parola yanlış"));
    }
    emit(app, HostStatus::Connected { peer: peer.to_string() });

    // --- Oturum ---
    let geo = capture::primary_geometry().map_err(io::Error::other)?;
    let input_tx = input::spawn_input_thread(geo);

    let reader = async {
        loop {
            if let Message::Input(ev) = read_message(&mut rd).await? {
                if input_tx.send(ev).is_err() {
                    return Err(io::Error::other("girdi iş parçacığı durdu"));
                }
            }
        }
    };

    let writer = async {
        let mut ticker = tokio::time::interval(Duration::from_millis(1000 / MAX_FPS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            // Yakalama + sıkıştırma CPU-yoğun ve bloklayan iş: ayrı havuzda çalışsın.
            let frame = tokio::task::spawn_blocking(move || {
                let jpeg = capture::capture_jpeg(JPEG_QUALITY)?;
                // Yakalanan görüntüde imleç yok; konumunu ayrıca gönderiyoruz.
                Ok::<_, String>(encode_frame(capture::cursor_position(&geo), &jpeg))
            })
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
            write_message(&mut wr, &Message::Frame(frame)).await?;
        }
    };

    // Taraflardan biri hata verirse (ör. bağlantı koptu) ikisi de durur.
    tokio::select! {
        r = reader => r,
        w = writer => w,
    }
}
