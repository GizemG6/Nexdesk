//! Persistent device identity for the relay: a 9-digit ID that stays the same
//! across launches (so it can be remembered) and a secret that proves to the
//! relay that this device owns the ID.

use crate::relay_proto::{valid_id, ID_MAX, ID_MIN, SECRET_LEN};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

const FILE_NAME: &str = "device.json";

#[derive(Clone)]
pub struct Identity {
    pub id: u64,
    pub secret: [u8; SECRET_LEN],
}

#[derive(Serialize, Deserialize)]
struct Stored {
    id: u64,
    secret: String,
}

/// Loads the identity from `dir`, or creates and saves a new one.
pub fn load_or_create(dir: &Path) -> Identity {
    let path = dir.join(FILE_NAME);
    if let Ok(text) = fs::read_to_string(&path)
        && let Ok(stored) = serde_json::from_str::<Stored>(&text)
        && valid_id(stored.id)
        && let Some(secret) = from_hex(&stored.secret)
    {
        return Identity { id: stored.id, secret };
    }

    let identity = Identity { id: rand::random_range(ID_MIN..=ID_MAX), secret: rand::random() };
    let stored = Stored { id: identity.id, secret: to_hex(&identity.secret) };
    let saved = fs::create_dir_all(dir)
        .and_then(|()| fs::write(&path, serde_json::to_string_pretty(&stored).unwrap()));
    if let Err(e) = saved {
        // Still usable, but the ID will change on the next launch.
        eprintln!("[identity] could not save {}: {e}", path.display());
    }
    identity
}

/// 482913557 → "482 913 557"
pub fn format_id(id: u64) -> String {
    let s = id.to_string();
    s.as_bytes()
        .chunks(3)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join(" ")
}

/// "482 913 557" / "482-913-557" / "482913557" → Some(482913557)
pub fn parse_id(s: &str) -> Option<u64> {
    let digits: String = s.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    if digits.len() != 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|id| valid_id(*id))
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Option<[u8; SECRET_LEN]> {
    if s.len() != SECRET_LEN * 2 {
        return None;
    }
    let mut out = [0u8; SECRET_LEN];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_ids() {
        assert_eq!(format_id(482_913_557), "482 913 557");
        assert_eq!(parse_id("482 913 557"), Some(482_913_557));
        assert_eq!(parse_id(" 482-913-557 "), Some(482_913_557));
        assert_eq!(parse_id("192.168.1.5"), None);
        assert_eq!(parse_id("012345678"), None); // below the valid range
        assert_eq!(parse_id("12345"), None);
    }

    #[test]
    fn identity_survives_restart() {
        let dir = std::env::temp_dir().join(format!("nexdesk-test-{}", rand::random::<u64>()));
        let first = load_or_create(&dir);
        let second = load_or_create(&dir);
        assert_eq!(first.id, second.id);
        assert_eq!(first.secret, second.secret);
        let _ = fs::remove_dir_all(&dir);
    }
}
