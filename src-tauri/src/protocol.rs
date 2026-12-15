//! Wire protocol between Host and Viewer.
//!
//! Every message: `[u32 length (big-endian)][u8 tag][payload]`
//! The length covers the tag byte plus the payload.
//!
//! All messages travel inside TLS (see `secure.rs`). Connection flow:
//!   Viewer → Host   : Pake(SPAKE2 message)
//!   Host   → Viewer : Pake(SPAKE2 message)
//!   Viewer → Host   : Confirm(viewer confirmation)
//!   Host   → Viewer : Confirm(host confirmation)  — or AuthResult(false) on a wrong password
//!   then Host → Frame(...)...  and  Viewer → Input(event)...

use serde::{Deserialize, Serialize};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const DEFAULT_PORT: u16 = 7070;
/// Keeps a malicious or broken peer from making us allocate a huge buffer.
const MAX_MESSAGE_LEN: usize = 32 * 1024 * 1024;
/// Largest message accepted before authentication completes, so an
/// unauthenticated peer cannot make us allocate large buffers.
pub const MAX_HANDSHAKE_LEN: usize = 1024;

const TAG_PAKE: u8 = 1;
const TAG_CONFIRM: u8 = 2;
const TAG_AUTH_RESULT: u8 = 3;
const TAG_FRAME: u8 = 4;
const TAG_INPUT: u8 = 5;

/// Mouse/keyboard event sent from Viewer to Host. Arrives from the UI as JSON.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    /// x, y: position on screen, 0.0–1.0 (resolution independent).
    MouseMove { x: f64, y: f64 },
    MouseButton { button: MouseButton, down: bool },
    /// Number of wheel "notches"; positive = down / right.
    Scroll { dx: i32, dy: i32 },
    /// `key`: the browser's KeyboardEvent.key ("a", "Enter", "Shift"...)
    Key { key: String, down: bool },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug)]
pub enum Message {
    Pake(Vec<u8>),
    Confirm([u8; 32]),
    AuthResult(bool),
    /// Payload on the wire: `[f32 cursor x][f32 cursor y][jpeg]` (big-endian).
    /// The Viewer passes it to the UI as-is; the UI decodes the header itself.
    Frame(Vec<u8>),
    Input(InputEvent),
}

/// Frame header size (cursor x + y).
pub const FRAME_HEADER_LEN: usize = 8;

/// Builds a frame payload. `cursor`: position in 0–1, or `None` when off screen.
pub fn encode_frame(cursor: Option<(f32, f32)>, jpeg: &[u8]) -> Vec<u8> {
    let (x, y) = cursor.unwrap_or((-1.0, -1.0));
    let mut buf = Vec::with_capacity(FRAME_HEADER_LEN + jpeg.len());
    buf.extend_from_slice(&x.to_be_bytes());
    buf.extend_from_slice(&y.to_be_bytes());
    buf.extend_from_slice(jpeg);
    buf
}

pub async fn write_message<W: AsyncWrite + Unpin>(w: &mut W, msg: &Message) -> io::Result<()> {
    let (tag, payload): (u8, std::borrow::Cow<[u8]>) = match msg {
        Message::Pake(m) => (TAG_PAKE, m[..].into()),
        Message::Confirm(t) => (TAG_CONFIRM, t[..].into()),
        Message::AuthResult(ok) => (TAG_AUTH_RESULT, vec![*ok as u8].into()),
        Message::Frame(jpeg) => (TAG_FRAME, jpeg[..].into()),
        Message::Input(ev) => (TAG_INPUT, serde_json::to_vec(ev)?.into()),
    };
    let len = u32::try_from(payload.len() + 1).map_err(|_| io::Error::other("message too large"))?;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_u8(tag).await?;
    w.write_all(&payload).await?;
    w.flush().await
}

pub async fn read_message<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Message> {
    read_message_limited(r, MAX_MESSAGE_LEN).await
}

pub async fn read_message_limited<R: AsyncRead + Unpin>(r: &mut R, max_len: usize) -> io::Result<Message> {
    let len = r.read_u32().await? as usize;
    if len == 0 || len > max_len {
        return Err(bad_data(format!("invalid message length: {len}")));
    }
    let tag = r.read_u8().await?;
    let mut payload = vec![0u8; len - 1];
    r.read_exact(&mut payload).await?;

    Ok(match tag {
        TAG_PAKE => Message::Pake(payload),
        TAG_CONFIRM => Message::Confirm(to_32(&payload)?),
        TAG_AUTH_RESULT => Message::AuthResult(payload.first() == Some(&1)),
        TAG_FRAME if payload.len() >= FRAME_HEADER_LEN => Message::Frame(payload),
        TAG_FRAME => return Err(bad_data("frame header missing")),
        TAG_INPUT => Message::Input(serde_json::from_slice(&payload).map_err(bad_data)?),
        other => return Err(bad_data(format!("unknown message tag: {other}"))),
    })
}

fn to_32(b: &[u8]) -> io::Result<[u8; 32]> {
    b.try_into().map_err(|_| bad_data("expected 32 bytes"))
}

fn bad_data(e: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

