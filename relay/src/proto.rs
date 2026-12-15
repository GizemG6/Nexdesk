//! Rendezvous protocol between Nexdesk apps and the relay server.
//!
//! This file is shared: the relay compiles it as `proto`, and the app includes
//! it with `#[path]`, so both sides always agree on the wire format.
//!
//! Every connection to the relay starts with a fixed-size [`Hello`]. After that
//! both sides exchange fixed-size [`Packet`]s until the relay answers `Paired`;
//! from then on the relay only copies bytes between the two peers. The app runs
//! its own TLS + SPAKE2 handshake end to end over that pipe, so the relay never
//! sees screen images, input or the password.
//!
//! Flow:
//! - Host  → relay: `Register{id, secret}` on a long-lived control connection,
//!   relay answers `Registered`, then the host sends `Ping` every few seconds.
//! - Viewer → relay: `Connect{id}`; the relay sends `Incoming(token)` to the host.
//! - Host  → relay: new connection with `Accept{token}`; the relay answers the
//!   viewer with `Paired` and joins the two connections.
#![allow(dead_code)] // each side uses only part of the protocol

use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAGIC: [u8; 4] = *b"NXR1";
pub const DEFAULT_RELAY_PORT: u16 = 7071;
pub const SECRET_LEN: usize = 16;

/// Device IDs are 9-digit numbers, so they are easy to read out and type.
pub const ID_MIN: u64 = 100_000_000;
pub const ID_MAX: u64 = 999_999_999;

pub fn valid_id(id: u64) -> bool {
    (ID_MIN..=ID_MAX).contains(&id)
}

/// First message of every connection to the relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hello {
    /// Host control connection. `secret` lets the same device take over its
    /// ID again (e.g. after a network change) while the old connection lingers.
    Register { id: u64, secret: [u8; SECRET_LEN] },
    /// Viewer wants to reach the host with this ID.
    Connect { id: u64 },
    /// Host data connection answering `Incoming(token)`.
    Accept { token: u64 },
}

/// magic + kind + u64 + secret
pub const HELLO_LEN: usize = 4 + 1 + 8 + SECRET_LEN;

impl Hello {
    pub fn encode(&self) -> [u8; HELLO_LEN] {
        let (kind, value, secret) = match self {
            Hello::Register { id, secret } => (1u8, *id, *secret),
            Hello::Connect { id } => (2, *id, [0; SECRET_LEN]),
            Hello::Accept { token } => (3, *token, [0; SECRET_LEN]),
        };
        let mut buf = [0u8; HELLO_LEN];
        buf[..4].copy_from_slice(&MAGIC);
        buf[4] = kind;
        buf[5..13].copy_from_slice(&value.to_be_bytes());
        buf[13..].copy_from_slice(&secret);
        buf
    }

    pub fn decode(buf: &[u8; HELLO_LEN]) -> io::Result<Self> {
        if buf[..4] != MAGIC {
            return Err(invalid("not a Nexdesk relay client"));
        }
        let value = u64::from_be_bytes(buf[5..13].try_into().unwrap());
        let mut secret = [0u8; SECRET_LEN];
        secret.copy_from_slice(&buf[13..]);
        match buf[4] {
            1 => Ok(Hello::Register { id: value, secret }),
            2 => Ok(Hello::Connect { id: value }),
            3 => Ok(Hello::Accept { token: value }),
            _ => Err(invalid("unknown hello")),
        }
    }
}

/// Why the relay refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayError {
    /// Another device is registered with this ID.
    IdTaken,
    /// No host is online with this ID.
    NotFound,
    /// The host did not answer in time.
    Timeout,
    /// Too many connections from this address.
    RateLimited,
    /// Malformed request.
    BadRequest,
}

impl RelayError {
    fn code(self) -> u64 {
        match self {
            RelayError::IdTaken => 1,
            RelayError::NotFound => 2,
            RelayError::Timeout => 3,
            RelayError::RateLimited => 4,
            RelayError::BadRequest => 5,
        }
    }

    fn from_code(code: u64) -> Self {
        match code {
            1 => RelayError::IdTaken,
            2 => RelayError::NotFound,
            3 => RelayError::Timeout,
            4 => RelayError::RateLimited,
            _ => RelayError::BadRequest,
        }
    }
}

/// Messages after the hello (both directions).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packet {
    /// Host → relay keep-alive (also keeps NAT mappings open).
    Ping,
    /// Relay → host answer to `Ping`.
    Pong,
    /// Relay → host: the ID is now ours.
    Registered,
    /// Relay → host: a viewer is waiting; open a data connection with this token.
    Incoming(u64),
    /// Relay → viewer: you are now connected to the host, raw bytes follow.
    Paired,
    Error(RelayError),
}

/// code + u64
pub const PACKET_LEN: usize = 1 + 8;

impl Packet {
    pub fn encode(&self) -> [u8; PACKET_LEN] {
        let (code, value) = match self {
            Packet::Ping => (1u8, 0),
            Packet::Pong => (2, 0),
            Packet::Registered => (3, 0),
            Packet::Incoming(token) => (4, *token),
            Packet::Paired => (5, 0),
            Packet::Error(e) => (6, e.code()),
        };
        let mut buf = [0u8; PACKET_LEN];
        buf[0] = code;
        buf[1..].copy_from_slice(&value.to_be_bytes());
        buf
    }

    pub fn decode(buf: &[u8; PACKET_LEN]) -> io::Result<Self> {
        let value = u64::from_be_bytes(buf[1..].try_into().unwrap());
        Ok(match buf[0] {
            1 => Packet::Ping,
            2 => Packet::Pong,
            3 => Packet::Registered,
            4 => Packet::Incoming(value),
            5 => Packet::Paired,
            6 => Packet::Error(RelayError::from_code(value)),
            _ => return Err(invalid("unknown packet")),
        })
    }
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

// Reads use exact sizes (no buffering), so not a single byte past the protocol
// messages is consumed: after `Paired` the stream belongs to the peers.

pub async fn read_hello<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Hello> {
    let mut buf = [0u8; HELLO_LEN];
    r.read_exact(&mut buf).await?;
    Hello::decode(&buf)
}

pub async fn write_hello<W: AsyncWrite + Unpin>(w: &mut W, hello: &Hello) -> io::Result<()> {
    w.write_all(&hello.encode()).await?;
    w.flush().await
}

pub async fn read_packet<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Packet> {
    let mut buf = [0u8; PACKET_LEN];
    r.read_exact(&mut buf).await?;
    Packet::decode(&buf)
}

pub async fn write_packet<W: AsyncWrite + Unpin>(w: &mut W, packet: &Packet) -> io::Result<()> {
    w.write_all(&packet.encode()).await?;
    w.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_roundtrip() {
        for h in [
            Hello::Register { id: 123_456_789, secret: [7; SECRET_LEN] },
            Hello::Connect { id: 987_654_321 },
            Hello::Accept { token: u64::MAX },
        ] {
            assert_eq!(Hello::decode(&h.encode()).unwrap(), h);
        }
    }

    #[test]
    fn packet_roundtrip() {
        for p in [
            Packet::Ping,
            Packet::Pong,
            Packet::Registered,
            Packet::Incoming(42),
            Packet::Paired,
            Packet::Error(RelayError::NotFound),
            Packet::Error(RelayError::RateLimited),
        ] {
            assert_eq!(Packet::decode(&p.encode()).unwrap(), p);
        }
    }

    #[test]
    fn rejects_wrong_magic() {
        let mut buf = Hello::Connect { id: 123_456_789 }.encode();
        buf[0] = b'X';
        assert!(Hello::decode(&buf).is_err());
    }
}
