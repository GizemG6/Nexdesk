//! Applies mouse/keyboard events from the Viewer on the Host machine.
//!
//! `Enigo` cannot be moved between threads on some platforms (macOS),
//! so all events are handled on one dedicated thread.

use crate::capture::Geometry;
use crate::protocol::{InputEvent, MouseButton};
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use std::sync::mpsc::{self, Sender};

/// Starts the input thread. The thread exits when the returned `Sender` is dropped.
pub fn spawn_input_thread(geo: Geometry) -> Sender<InputEvent> {
    let (tx, rx) = mpsc::channel::<InputEvent>();
    std::thread::Builder::new()
        .name("nexdesk-input".into())
        .spawn(move || {
            let mut enigo = match Enigo::new(&Settings::default()) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("[input] failed to initialize Enigo: {e}");
                    return;
                }
            };
            for ev in rx {
                if let Err(e) = apply(&mut enigo, geo, ev) {
                    eprintln!("[input] failed to apply event: {e}");
                }
            }
        })
        .expect("failed to spawn input thread");
    tx
}

fn apply(enigo: &mut Enigo, geo: Geometry, ev: InputEvent) -> Result<(), enigo::InputError> {
    match ev {
        InputEvent::MouseMove { x, y } => {
            let px = geo.x + (x.clamp(0.0, 1.0) * (geo.width.saturating_sub(1)) as f64).round() as i32;
            let py = geo.y + (y.clamp(0.0, 1.0) * (geo.height.saturating_sub(1)) as f64).round() as i32;
            enigo.move_mouse(px, py, Coordinate::Abs)
        }
        InputEvent::MouseButton { button, down } => {
            let b = match button {
                MouseButton::Left => Button::Left,
                MouseButton::Right => Button::Right,
                MouseButton::Middle => Button::Middle,
            };
            enigo.button(b, direction(down))
        }
        InputEvent::Scroll { dx, dy } => {
            if dy != 0 {
                enigo.scroll(dy, Axis::Vertical)?;
            }
            if dx != 0 {
                enigo.scroll(dx, Axis::Horizontal)?;
            }
            Ok(())
        }
        InputEvent::Key { key, down } => match map_key(&key) {
            Some(k) => enigo.key(k, direction(down)),
            None => Ok(()), // Silently ignore keys we do not recognize.
        },
    }
}

fn direction(down: bool) -> Direction {
    if down { Direction::Press } else { Direction::Release }
}

/// Maps the browser's `KeyboardEvent.key` value to an Enigo key.
fn map_key(key: &str) -> Option<Key> {
    Some(match key {
        "Enter" => Key::Return,
        "Backspace" => Key::Backspace,
        "Tab" => Key::Tab,
        "Escape" => Key::Escape,
        " " => Key::Space,
        "Delete" => Key::Delete,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "ArrowUp" => Key::UpArrow,
        "ArrowDown" => Key::DownArrow,
        "ArrowLeft" => Key::LeftArrow,
        "ArrowRight" => Key::RightArrow,
        "Shift" => Key::Shift,
        "Control" => Key::Control,
        "Alt" => Key::Alt,
        "Meta" => Key::Meta,
        "CapsLock" => Key::CapsLock,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        // Single-character keys (letters, digits, punctuation, ç/ğ/ş...).
        k => {
            let mut chars = k.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Unicode(c),
                _ => return None,
            }
        }
    })
}
