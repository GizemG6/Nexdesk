//! Nexdesk relay server.
//!
//! Hosts behind NAT keep a control connection open to the relay under their
//! device ID. A viewer asks for that ID, the relay tells the host, the host opens
//! a data connection, and the relay joins the viewer and host connections and
//! copies bytes between them. The traffic is end-to-end encrypted by the apps
//! (TLS + SPAKE2), so the relay only ever sees ciphertext.
//!
//! Usage: `nexdesk-relay [listen address]` (default `0.0.0.0:7071`).

mod proto;

use proto::*;
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Semaphore};
use tokio::time::timeout;

/// A new connection must send its hello within this time.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Hosts ping every ~20 s; a silent host is dropped after this long.
const HOST_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a viewer waits for the host to open its data connection.
const PAIR_TIMEOUT: Duration = Duration::from_secs(15);
/// Per-IP connection rate limit.
const RATE_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT: u32 = 60;
/// Upper bound on simultaneously open connections.
const MAX_CONNECTIONS: usize = 4096;

macro_rules! log {
    ($($arg:tt)*) => {{
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
        eprintln!("{h:02}:{m:02}:{s:02} {}", format_args!($($arg)*));
    }};
}

struct HostEntry {
    secret: [u8; SECRET_LEN],
    /// Identifies the control connection, so a replaced one does not remove its successor.
    conn_id: u64,
    /// Pairing tokens for the host's control connection.
    incoming: mpsc::Sender<u64>,
}

struct Relay {
    hosts: Mutex<HashMap<u64, HostEntry>>,
    /// Viewers waiting for the host's data connection, by token.
    pending: Mutex<HashMap<u64, oneshot::Sender<TcpStream>>>,
    rate: Mutex<HashMap<IpAddr, (Instant, u32)>>,
    connections: Arc<Semaphore>,
    next_conn_id: AtomicU64,
}

impl Relay {
    fn new() -> Self {
        Relay {
            hosts: Mutex::default(),
            pending: Mutex::default(),
            rate: Mutex::default(),
            connections: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            next_conn_id: AtomicU64::new(1),
        }
    }

    /// Fixed-window rate limit per IP address.
    fn allow(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut rate = self.rate.lock().unwrap();
        if rate.len() > 10_000 {
            rate.retain(|_, (start, _)| now.duration_since(*start) < RATE_WINDOW);
        }
        let (start, count) = rate.entry(ip).or_insert((now, 0));
        if now.duration_since(*start) >= RATE_WINDOW {
            *start = now;
            *count = 0;
        }
        *count += 1;
        *count <= RATE_LIMIT
    }
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let addr = std::env::args().nth(1).unwrap_or_else(|| format!("0.0.0.0:{DEFAULT_RELAY_PORT}"));
    let listener = TcpListener::bind(&addr).await?;
    log!("Nexdesk relay listening on {addr}");
    tokio::select! {
        _ = serve(listener, Arc::new(Relay::new())) => Ok(()),
        _ = tokio::signal::ctrl_c() => {
            log!("shutting down");
            Ok(())
        }
    }
}

async fn serve(listener: TcpListener, relay: Arc<Relay>) {
    loop {
        let (mut stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                log!("accept failed: {e}");
                // E.g. out of file descriptors: back off instead of spinning.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        if !relay.allow(peer.ip()) {
            let _ = write_packet(&mut stream, &Packet::Error(RelayError::RateLimited)).await;
            continue;
        }
        let Ok(permit) = relay.connections.clone().try_acquire_owned() else {
            log!("connection limit reached, dropping {peer}");
            continue;
        };
        let relay = relay.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(&relay, stream, peer).await {
                log!("{peer}: {e}");
            }
            drop(permit);
        });
    }
}

async fn handle(relay: &Relay, mut stream: TcpStream, peer: SocketAddr) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let hello = timeout(HELLO_TIMEOUT, read_hello(&mut stream))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no hello"))??;
    match hello {
        Hello::Register { id, secret } => host_control(relay, stream, peer, id, secret).await,
        Hello::Connect { id } => viewer(relay, stream, peer, id).await,
        Hello::Accept { token } => {
            accept(relay, stream, token);
            Ok(())
        }
    }
}

/// Long-lived control connection of a host: keeps the ID registered, answers
/// pings and announces waiting viewers.
async fn host_control(
    relay: &Relay,
    mut stream: TcpStream,
    peer: SocketAddr,
    id: u64,
    secret: [u8; SECRET_LEN],
) -> io::Result<()> {
    if !valid_id(id) {
        return write_packet(&mut stream, &Packet::Error(RelayError::BadRequest)).await;
    }
    let conn_id = relay.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::channel(8);
    let taken = {
        let mut hosts = relay.hosts.lock().unwrap();
        match hosts.get(&id) {
            Some(existing) if existing.secret != secret => true,
            _ => {
                // Same device again (or a new ID): take over. Dropping the old entry
                // closes the old connection's channel, which ends its loop below.
                hosts.insert(id, HostEntry { secret, conn_id, incoming: tx });
                false
            }
        }
    };
    if taken {
        return write_packet(&mut stream, &Packet::Error(RelayError::IdTaken)).await;
    }
    log!("host {id} registered from {peer}");

    let result = async {
        write_packet(&mut stream, &Packet::Registered).await?;
        let (mut rd, mut wr) = stream.split();
        // Manual buffering keeps reads cancel-safe inside select!.
        let mut buf = [0u8; PACKET_LEN];
        let mut filled = 0;
        let mut deadline = Instant::now() + HOST_IDLE_TIMEOUT;
        loop {
            tokio::select! {
                n = rd.read(&mut buf[filled..]) => {
                    let n = n?;
                    if n == 0 {
                        return Ok(());
                    }
                    filled += n;
                    if filled == PACKET_LEN {
                        filled = 0;
                        deadline = Instant::now() + HOST_IDLE_TIMEOUT;
                        match Packet::decode(&buf)? {
                            Packet::Ping => write_packet(&mut wr, &Packet::Pong).await?,
                            other => return Err(io::Error::other(format!("unexpected {other:?}"))),
                        }
                    }
                }
                token = rx.recv() => match token {
                    Some(token) => write_packet(&mut wr, &Packet::Incoming(token)).await?,
                    // Replaced by a newer connection of the same device.
                    None => return Ok(()),
                },
                _ = tokio::time::sleep_until(deadline.into()) => {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "host stopped pinging"));
                }
            }
        }
    }
    .await;

    let mut hosts = relay.hosts.lock().unwrap();
    if hosts.get(&id).is_some_and(|e| e.conn_id == conn_id) {
        hosts.remove(&id);
    }
    log!("host {id} unregistered");
    result
}

/// A viewer asking for a host: announce it to the host, wait for the host's
/// data connection, then join the two.
async fn viewer(relay: &Relay, mut stream: TcpStream, peer: SocketAddr, id: u64) -> io::Result<()> {
    let incoming = relay.hosts.lock().unwrap().get(&id).map(|e| e.incoming.clone());
    let Some(incoming) = incoming else {
        return write_packet(&mut stream, &Packet::Error(RelayError::NotFound)).await;
    };

    let token: u64 = rand::random();
    let (tx, rx) = oneshot::channel();
    relay.pending.lock().unwrap().insert(token, tx);
    // A full channel means the host is flooded with requests: treat as no answer.
    let host = match incoming.try_send(token) {
        Ok(()) => timeout(PAIR_TIMEOUT, rx).await.ok().and_then(Result::ok),
        Err(_) => None,
    };
    let Some(mut host) = host else {
        relay.pending.lock().unwrap().remove(&token);
        return write_packet(&mut stream, &Packet::Error(RelayError::Timeout)).await;
    };

    write_packet(&mut stream, &Packet::Paired).await?;
    log!("viewer {peer} paired with host {id}");
    let started = Instant::now();
    let result = tokio::io::copy_bidirectional(&mut stream, &mut host).await;
    let _ = host.shutdown().await;
    match result {
        Ok((up, down)) => log!(
            "session {peer} <-> {id} ended after {}s ({} KB up, {} KB down)",
            started.elapsed().as_secs(),
            up / 1024,
            down / 1024
        ),
        Err(e) => log!("session {peer} <-> {id} ended after {}s: {e}", started.elapsed().as_secs()),
    }
    Ok(())
}

/// The host's data connection for a waiting viewer.
fn accept(relay: &Relay, stream: TcpStream, token: u64) {
    // An unknown token (expired or guessed) just closes the connection.
    if let Some(tx) = relay.pending.lock().unwrap().remove(&token) {
        let _ = tx.send(stream);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn start_relay() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, Arc::new(Relay::new())));
        addr
    }

    async fn open(addr: SocketAddr, hello: Hello) -> TcpStream {
        let mut s = TcpStream::connect(addr).await.unwrap();
        write_hello(&mut s, &hello).await.unwrap();
        s
    }

    async fn register(addr: SocketAddr, id: u64, secret: [u8; SECRET_LEN]) -> (TcpStream, Packet) {
        let mut s = open(addr, Hello::Register { id, secret }).await;
        let answer = read_packet(&mut s).await.unwrap();
        (s, answer)
    }

    #[tokio::test]
    async fn pairs_viewer_with_host_and_copies_bytes() {
        let addr = start_relay().await;
        let id = 123_456_789;
        let (mut control, answer) = register(addr, id, [1; SECRET_LEN]).await;
        assert_eq!(answer, Packet::Registered);

        write_packet(&mut control, &Packet::Ping).await.unwrap();
        assert_eq!(read_packet(&mut control).await.unwrap(), Packet::Pong);

        let mut viewer = open(addr, Hello::Connect { id }).await;
        let Packet::Incoming(token) = read_packet(&mut control).await.unwrap() else {
            panic!("expected Incoming");
        };
        let mut data = open(addr, Hello::Accept { token }).await;
        assert_eq!(read_packet(&mut viewer).await.unwrap(), Packet::Paired);

        viewer.write_all(b"hello host").await.unwrap();
        let mut buf = [0u8; 10];
        data.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hello host");

        data.write_all(b"hi viewer!").await.unwrap();
        viewer.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hi viewer!");
    }

    #[tokio::test]
    async fn unknown_id_is_not_found() {
        let addr = start_relay().await;
        let mut viewer = open(addr, Hello::Connect { id: 111_111_111 }).await;
        assert_eq!(read_packet(&mut viewer).await.unwrap(), Packet::Error(RelayError::NotFound));
    }

    #[tokio::test]
    async fn id_is_protected_by_secret() {
        let addr = start_relay().await;
        let id = 222_222_222;
        let (_first, answer) = register(addr, id, [1; SECRET_LEN]).await;
        assert_eq!(answer, Packet::Registered);

        // Another device cannot take the ID…
        let (_, answer) = register(addr, id, [2; SECRET_LEN]).await;
        assert_eq!(answer, Packet::Error(RelayError::IdTaken));

        // …but the same device can (e.g. reconnecting after a network change).
        let (_second, answer) = register(addr, id, [1; SECRET_LEN]).await;
        assert_eq!(answer, Packet::Registered);
    }

    #[tokio::test]
    async fn unknown_token_is_closed() {
        let addr = start_relay().await;
        let mut data = open(addr, Hello::Accept { token: 42 }).await;
        let mut buf = [0u8; 1];
        assert_eq!(data.read(&mut buf).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn invalid_id_is_rejected() {
        let addr = start_relay().await;
        let (_, answer) = register(addr, 42, [1; SECRET_LEN]).await;
        assert_eq!(answer, Packet::Error(RelayError::BadRequest));
    }
}
