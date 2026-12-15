//! Screen capture: grabs the primary monitor and compresses it to JPEG.

use jpeg_encoder::{ColorType, Encoder};
use xcap::Monitor;

/// Position and size of the primary monitor on the desktop.
/// Used to map normalized (0–1) mouse coordinates to real screen coordinates.
#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Finds the primary monitor (falls back to the first one).
fn primary_monitor() -> Result<Monitor, String> {
    let monitors = Monitor::all().map_err(|e| format!("Monitörler listelenemedi: {e}"))?;
    let mut fallback = None;
    for m in monitors {
        if m.is_primary().unwrap_or(false) {
            return Ok(m);
        }
        fallback.get_or_insert(m);
    }
    fallback.ok_or_else(|| "Hiç monitör bulunamadı".to_string())
}

pub fn primary_geometry() -> Result<Geometry, String> {
    let m = primary_monitor()?;
    let err = |e: xcap::XCapError| format!("Monitör bilgisi okunamadı: {e}");
    Ok(Geometry {
        x: m.x().map_err(err)?,
        y: m.y().map_err(err)?,
        width: m.width().map_err(err)?,
        height: m.height().map_err(err)?,
    })
}

/// Cursor position within the monitor (0–1). `None` if the cursor is on another monitor.
pub fn cursor_position(geo: &Geometry) -> Option<(f32, f32)> {
    use mouse_position::mouse_position::Mouse;
    let Mouse::Position { x, y } = Mouse::get_mouse_position() else {
        return None;
    };
    let nx = (x - geo.x) as f32 / geo.width as f32;
    let ny = (y - geo.y) as f32 / geo.height as f32;
    ((0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny)).then_some((nx, ny))
}

/// Captures the primary screen and returns JPEG bytes at the given quality (1-100).
pub fn capture_jpeg(quality: u8) -> Result<Vec<u8>, String> {
    let monitor = primary_monitor()?;
    let rgba = monitor
        .capture_image()
        .map_err(|e| format!("Ekran yakalanamadı: {e}"))?;
    let (w, h) = rgba.dimensions();

    // jpeg-encoder accepts RGBA directly (ignoring alpha), so no separate RGB
    // conversion is needed. Thanks to SIMD it is several times faster than
    // the `image` crate's encoder.
    let mut buf = Vec::with_capacity(256 * 1024);
    Encoder::new(&mut buf, quality.clamp(1, 100))
        .encode(rgba.as_raw(), w as u16, h as u16, ColorType::Rgba)
        .map_err(|e| format!("JPEG sıkıştırma hatası: {e}"))?;
    Ok(buf)
}
