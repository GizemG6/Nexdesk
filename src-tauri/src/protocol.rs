//! Host ile Viewer arasındaki tel protokolü.
//!
//! Her mesaj: `[u32 uzunluk (big-endian)][u8 tür][yük]`
//! Uzunluk, tür baytı + yük boyutudur.
//!
//! Bağlantı akışı:
//!   Host   → Viewer : Challenge(32 bayt rastgele)
//!   Viewer → Host   : Auth(HMAC-SHA256(parola, challenge))
//!   Host   → Viewer : AuthResult(ok)
//!   ardından Host → Frame(jpeg)...  ve  Viewer → Input(olay)...

use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const DEFAULT_PORT: u16 = 7070;
/// Kötü niyetli/bozuk bir karşı tarafın bizi devasa tampon ayırmaya zorlamasını engeller.
const MAX_MESSAGE_LEN: usize = 32 * 1024 * 1024;

const TAG_CHALLENGE: u8 = 1;
const TAG_AUTH: u8 = 2;
const TAG_AUTH_RESULT: u8 = 3;
const TAG_FRAME: u8 = 4;
const TAG_INPUT: u8 = 5;

/// Viewer'dan Host'a giden fare/klavye olayı. Arayüzden JSON olarak gelir.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    /// x, y: ekran üzerindeki konum, 0.0–1.0 arası (çözünürlükten bağımsız).
    MouseMove { x: f64, y: f64 },
    MouseButton { button: MouseButton, down: bool },
    /// Tekerlek "çentik" sayısı; pozitif = aşağı / sağa.
    Scroll { dx: i32, dy: i32 },
    /// `key`: tarayıcıdaki KeyboardEvent.key ("a", "Enter", "Shift"...)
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
    Challenge([u8; 32]),
    Auth([u8; 32]),
    AuthResult(bool),
    /// Tel üzerindeki yük: `[f32 imleç x][f32 imleç y][jpeg]` (big-endian).
    /// Viewer bu yükü olduğu gibi arayüze iletir; arayüz başlığı kendisi çözer.
    Frame(Vec<u8>),
    Input(InputEvent),
}

/// Kare başlığı boyutu (imleç x + y).
pub const FRAME_HEADER_LEN: usize = 8;

/// Kare yükünü oluşturur. `cursor`: 0–1 arası konum; ekran dışındaysa `None`.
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
        Message::Challenge(n) => (TAG_CHALLENGE, n[..].into()),
        Message::Auth(m) => (TAG_AUTH, m[..].into()),
        Message::AuthResult(ok) => (TAG_AUTH_RESULT, vec![*ok as u8].into()),
        Message::Frame(jpeg) => (TAG_FRAME, jpeg[..].into()),
        Message::Input(ev) => (TAG_INPUT, serde_json::to_vec(ev)?.into()),
    };
    let len = u32::try_from(payload.len() + 1).map_err(|_| io::Error::other("mesaj çok büyük"))?;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_u8(tag).await?;
    w.write_all(&payload).await?;
    w.flush().await
}

pub async fn read_message<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Message> {
    let len = r.read_u32().await? as usize;
    if len == 0 || len > MAX_MESSAGE_LEN {
        return Err(bad_data(format!("geçersiz mesaj uzunluğu: {len}")));
    }
    let tag = r.read_u8().await?;
    let mut payload = vec![0u8; len - 1];
    r.read_exact(&mut payload).await?;

    Ok(match tag {
        TAG_CHALLENGE => Message::Challenge(to_32(&payload)?),
        TAG_AUTH => Message::Auth(to_32(&payload)?),
        TAG_AUTH_RESULT => Message::AuthResult(payload.first() == Some(&1)),
        TAG_FRAME if payload.len() >= FRAME_HEADER_LEN => Message::Frame(payload),
        TAG_FRAME => return Err(bad_data("kare başlığı eksik")),
        TAG_INPUT => Message::Input(serde_json::from_slice(&payload).map_err(bad_data)?),
        other => return Err(bad_data(format!("bilinmeyen mesaj türü: {other}"))),
    })
}

fn to_32(b: &[u8]) -> io::Result<[u8; 32]> {
    b.try_into().map_err(|_| bad_data("32 bayt bekleniyordu"))
}

fn bad_data(e: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

type HmacSha256 = Hmac<Sha256>;

/// Parolanın kendisini ağa göndermeden, bildiğimizi kanıtlayan imza.
pub fn auth_response(password: &str, challenge: &[u8; 32]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(password.as_bytes()).expect("HMAC her uzunlukta anahtar kabul eder");
    mac.update(challenge);
    mac.finalize().into_bytes().into()
}

/// Sabit zamanlı karşılaştırma (zamanlama saldırılarına karşı).
pub fn verify_auth(password: &str, challenge: &[u8; 32], response: &[u8; 32]) -> bool {
    let mut mac = HmacSha256::new_from_slice(password.as_bytes()).expect("HMAC her uzunlukta anahtar kabul eder");
    mac.update(challenge);
    mac.verify_slice(response).is_ok()
}
