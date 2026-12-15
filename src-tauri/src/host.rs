//! Host mode: accepts Viewers (on the LAN port or through the relay), authenticates
//! them with the password, streams screen frames and applies incoming mouse/keyboard events.

use crate::secure::{Fingerprint, Pake};
use crate::{capture, input, protocol::*};
use serde::Serialize;
use std::{io, time::Duration};
use tauri::{AppHandle, Emitter};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

/// Send at most this many frames per second (avoid burning CPU for nothing).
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

/// Opens the port. Errors (e.g. port in use) are returned here so the UI can show them.
pub async fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(("0.0.0.0", port)).await
}

/// Fixed settings of one sharing session.
pub struct HostConfig {
    pub password: String,
    pub tls: TlsAcceptor,
    /// Fingerprint of our own TLS certificate (for channel binding).
    pub fingerprint: Fingerprint,
}

/// A connection from a Viewer, either directly over the LAN or joined by the relay.
pub struct Incoming {
    pub stream: TcpStream,
    /// Shown in the UI ("who connected").
    pub peer: String,
}

/// Accepts LAN connections and queues them for [`serve`].
pub async fn accept_lan(listener: TcpListener, incoming: mpsc::Sender<Incoming>) {
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                if incoming.send(Incoming { stream, peer: peer.to_string() }).await.is_err() {
                    return;
                }
            }
            Err(e) => {
                eprintln!("[host] accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

/// Serves queued connections one after another: a single Viewer at a time.
pub async fn serve(mut incoming: mpsc::Receiver<Incoming>, config: HostConfig, app: AppHandle) {
    emit(&app, HostStatus::Waiting);
    while let Some(Incoming { stream, peer }) = incoming.recv().await {
        let reason = match handle_client(stream, &peer, &config, &app).await {
            Ok(()) => "connection closed".to_string(),
            Err(e) => e.to_string(),
        };
        emit(&app, HostStatus::Disconnected { peer, reason });
        emit(&app, HostStatus::Waiting);
    }
}

/// Time limit for each authentication stage.
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "authentication timed out")
}

async fn handle_client(stream: TcpStream, peer: &str, config: &HostConfig, app: &AppHandle) -> io::Result<()> {
    stream.set_nodelay(true)?;

    // --- TLS ---
    let tls = tokio::time::timeout(AUTH_TIMEOUT, config.tls.accept(stream))
        .await
        .map_err(|_| timed_out())??;
    let (mut rd, mut wr) = tokio::io::split(tls);

    // --- Authentication (SPAKE2 + channel binding) ---
    let key = tokio::time::timeout(AUTH_TIMEOUT, async {
        let Message::Pake(viewer_msg) = read_message_limited(&mut rd, MAX_HANDSHAKE_LEN).await? else {
            return Err(io::Error::other("unexpected message"));
        };
        let (pake, host_msg) = Pake::start_host(&config.password);
        write_message(&mut wr, &Message::Pake(host_msg)).await?;
        let key = pake.finish(&viewer_msg).map_err(io::Error::other)?;

        let Message::Confirm(tag) = read_message_limited(&mut rd, MAX_HANDSHAKE_LEN).await? else {
            return Err(io::Error::other("unexpected message"));
        };
        Ok((key.verify_viewer_confirm(&config.fingerprint, &tag)).then_some(key))
    })
    .await
    .map_err(|_| timed_out())??;

    let Some(key) = key else {
        // Wrong password — or someone is in the middle (fingerprint mismatch).
        let _ = write_message(&mut wr, &Message::AuthResult(false)).await;
        emit(app, HostStatus::AuthFailed { peer: peer.to_string() });
        // Slow down brute-force attempts.
        tokio::time::sleep(Duration::from_secs(2)).await;
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "wrong password"));
    };
    // Prove that we know the password too (so the Viewer never talks to a fake Host).
    write_message(&mut wr, &Message::Confirm(key.host_confirm(&config.fingerprint))).await?;
    emit(app, HostStatus::Connected { peer: peer.to_string() });

    // --- Session ---
    let geo = capture::primary_geometry().map_err(io::Error::other)?;
    let input_tx = input::spawn_input_thread(geo);

    let reader = async {
        loop {
            if let Message::Input(ev) = read_message(&mut rd).await? {
                if input_tx.send(ev).is_err() {
                    return Err(io::Error::other("input thread stopped"));
                }
            }
        }
    };

    let writer = async {
        let mut ticker = tokio::time::interval(Duration::from_millis(1000 / MAX_FPS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            // Capture + encoding is CPU-heavy, blocking work: run it on the blocking pool.
            let frame = tokio::task::spawn_blocking(move || {
                let jpeg = capture::capture_jpeg(JPEG_QUALITY)?;
                // The captured image has no cursor; send its position separately.
                Ok::<_, String>(encode_frame(capture::cursor_position(&geo), &jpeg))
            })
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
            write_message(&mut wr, &Message::Frame(frame)).await?;
        }
    };

    // If either side fails (e.g. the connection drops), both stop.
    tokio::select! {
        r = reader => r,
        w = writer => w,
    }
}
