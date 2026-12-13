//! Ekran yakalama: birincil monitörün görüntüsünü alıp JPEG'e sıkıştırır.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use jpeg_encoder::{ColorType, Encoder};
use xcap::Monitor;

/// Birincil monitörü bulur (yoksa ilk monitörü döner).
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

/// Birincil ekranı yakalar ve verilen kalitede (1-100) JPEG baytları döner.
pub fn capture_jpeg(quality: u8) -> Result<Vec<u8>, String> {
    let t0 = std::time::Instant::now();
    let monitor = primary_monitor()?;
    let rgba = monitor
        .capture_image()
        .map_err(|e| format!("Ekran yakalanamadı: {e}"))?;
    let t_capture = t0.elapsed();
    let (w, h) = rgba.dimensions();

    // jpeg-encoder RGBA'yı doğrudan alır (alfayı yok sayar); ayrı bir RGB
    // dönüşümüne gerek kalmıyor. SIMD sayesinde `image`'ın kodlayıcısından
    // kat kat hızlı.
    let mut buf = Vec::with_capacity(256 * 1024);
    Encoder::new(&mut buf, quality.clamp(1, 100))
        .encode(rgba.as_raw(), w as u16, h as u16, ColorType::Rgba)
        .map_err(|e| format!("JPEG sıkıştırma hatası: {e}"))?;
    eprintln!(
        "[capture] {w}x{h} yakalama {:?}, sıkıştırma {:?}, {} KB",
        t_capture,
        t0.elapsed() - t_capture,
        buf.len() / 1024
    );
    Ok(buf)
}

/// Arayüzde <img> ile göstermek için data URL üretir.
pub fn capture_data_url(quality: u8) -> Result<String, String> {
    let jpeg = capture_jpeg(quality)?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg)))
}
