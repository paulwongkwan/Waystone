use anyhow::{bail, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::model::{ImageMeta, Rect};

static NEXT_SCREENSHOT_ID: AtomicU64 = AtomicU64::new(1);

fn next_screenshot_id() -> String {
    format!("ss-{}", NEXT_SCREENSHOT_ID.fetch_add(1, Ordering::Relaxed))
}

pub const MIN_SCREENSHOT_DIM: u32 = 24;
pub const MIN_SCREENSHOT_AREA: u64 = 20_000;
pub const DEFAULT_MAX_IMAGE_EDGE: u32 = 1280;
pub const DEFAULT_MAX_IMAGE_BYTES: usize = 110_000;
pub const MIN_ADAPTIVE_EDGE: u32 = 320;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageFormat {
    #[default]
    Jpeg,
    Png,
}

impl ImageFormat {
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") | Some("jpeg") | Some("jpg") => Ok(Self::Jpeg),
            Some("png") => Ok(Self::Png),
            Some(other) => bail!("Unsupported image_format `{other}` (expected `jpeg` or `png`)"),
        }
    }

    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
        }
    }
}

/// Converts BGRA pixels in place to opaque RGBA pixels.
pub fn bgra_to_rgba_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
}

/// Fast zero-dependency bilinear downscaler for RGBA buffers.
/// Returns `(pixels, out_w, out_h)` without copying if no downscaling is needed.
pub fn downscale_rgba(src: Vec<u8>, src_w: u32, src_h: u32, max_edge: u32) -> (Vec<u8>, u32, u32) {
    if max_edge == 0 || src_w.max(src_h) <= max_edge || src_w == 0 || src_h == 0 {
        return (src, src_w, src_h);
    }
    let long = src_w.max(src_h) as f64;
    let ratio = max_edge as f64 / long;
    let dst_w = ((src_w as f64 * ratio).round() as u32).max(1);
    let dst_h = ((src_h as f64 * ratio).round() as u32).max(1);

    let mut dst = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    for dy in 0..dh {
        let fy = (dy as f64 + 0.5) * (sh as f64 / dh as f64) - 0.5;
        let y0 = (fy.floor().max(0.0) as usize).min(sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let wy = (fy - y0 as f64).clamp(0.0, 1.0);

        for dx in 0..dw {
            let fx = (dx as f64 + 0.5) * (sw as f64 / dw as f64) - 0.5;
            let x0 = (fx.floor().max(0.0) as usize).min(sw - 1);
            let x1 = (x0 + 1).min(sw - 1);
            let wx = (fx - x0 as f64).clamp(0.0, 1.0);

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;
            let out_i = (dy * dw + dx) * 4;

            for c in 0..3 {
                let p00 = src[i00 + c] as f64;
                let p10 = src[i10 + c] as f64;
                let p01 = src[i01 + c] as f64;
                let p11 = src[i11 + c] as f64;
                let top = p00 + (p10 - p00) * wx;
                let bot = p01 + (p11 - p01) * wx;
                dst[out_i + c] = (top + (bot - top) * wy).round().clamp(0.0, 255.0) as u8;
            }
            dst[out_i + 3] = 255;
        }
    }

    (dst, dst_w, dst_h)
}

pub fn encode_png_bytes(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let mut png_bytes = Vec::with_capacity((width as usize * height as usize) / 4);
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::FilterType::Sub);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgba)?;
    }
    Ok(png_bytes)
}

pub fn encode_png_base64(rgba: &[u8], width: u32, height: u32) -> Result<String> {
    Ok(STANDARD.encode(encode_png_bytes(rgba, width, height)?))
}

pub fn encode_jpeg_bytes(rgba: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>> {
    let pixel_count = (width as usize) * (height as usize);
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in rgba.as_chunks::<4>().0.iter().take(pixel_count) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut jpg_bytes = Vec::with_capacity(pixel_count / 6);
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg_bytes, quality);
    encoder.encode(&rgb, width, height, image::ExtendedColorType::Rgb8)?;
    Ok(jpg_bytes)
}

pub fn crop_bgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    region: Rect,
) -> Result<(Vec<u8>, u32, u32, f64, f64)> {
    let rx = (region.x.floor() as i64).clamp(0, src_w as i64) as u32;
    let ry = (region.y.floor() as i64).clamp(0, src_h as i64) as u32;
    let rx2 = ((region.x + region.width).ceil() as i64).clamp(0, src_w as i64) as u32;
    let ry2 = ((region.y + region.height).ceil() as i64).clamp(0, src_h as i64) as u32;
    let cw = rx2.saturating_sub(rx);
    let ch = ry2.saturating_sub(ry);
    if cw < MIN_SCREENSHOT_DIM || ch < MIN_SCREENSHOT_DIM {
        bail!("Requested crop region is too small or outside window ({cw}x{ch})");
    }
    let mut out = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
    let src_stride = (src_w as usize) * 4;
    let row_bytes = (cw as usize) * 4;
    let x_off = (rx as usize) * 4;
    for row in 0..ch as usize {
        let start = (ry as usize + row) * src_stride + x_off;
        out.extend_from_slice(&src[start..start + row_bytes]);
    }
    Ok((out, cw, ch, rx as f64, ry as f64))
}

/// Validates dimensions, optionally crops a window-local region, converts BGRA -> RGBA,
/// downscales if wider/taller than `max_edge`, and encodes with an adaptive byte budget.
pub fn capture_to_encoded_image(
    bgra: Vec<u8>,
    src_w: u32,
    src_h: u32,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
) -> Result<(String, ImageMeta)> {
    capture_pixel_buffer_to_encoded_image(
        bgra,
        src_w,
        src_h,
        max_edge,
        format,
        max_bytes,
        region,
        true,
    )
}

/// Validates dimensions, optionally crops a region from an RGBA buffer,
/// downscales if wider/taller than `max_edge`, and encodes with an adaptive byte budget.
#[allow(dead_code)]
pub fn capture_rgba_to_encoded_image(
    rgba: Vec<u8>,
    src_w: u32,
    src_h: u32,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
) -> Result<(String, ImageMeta)> {
    capture_pixel_buffer_to_encoded_image(
        rgba,
        src_w,
        src_h,
        max_edge,
        format,
        max_bytes,
        region,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn capture_pixel_buffer_to_encoded_image(
    mut buf: Vec<u8>,
    src_w: u32,
    src_h: u32,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
    is_bgra: bool,
) -> Result<(String, ImageMeta)> {
    let area = (src_w as u64) * (src_h as u64);
    if src_w < MIN_SCREENSHOT_DIM || src_h < MIN_SCREENSHOT_DIM || area < MIN_SCREENSHOT_AREA {
        bail!("Window screenshot is too small or degenerate ({src_w}x{src_h})");
    }
    let expected = (src_w as usize) * (src_h as usize) * 4;
    if buf.len() < expected {
        bail!(
            "Screenshot buffer too small: got {} bytes, expected {expected}",
            buf.len()
        );
    }
    buf.truncate(expected);

    let (mut working, crop_w, crop_h, offset_x, offset_y) = if let Some(reg) = region {
        crop_bgra(&buf, src_w, src_h, reg)?
    } else {
        (buf, src_w, src_h, 0.0, 0.0)
    };

    if is_bgra {
        bgra_to_rgba_in_place(&mut working);
    }
    let budget = if max_bytes == 0 {
        usize::MAX
    } else {
        max_bytes
    };
    let mut cur_edge = if max_edge == 0 {
        crop_w.max(crop_h)
    } else {
        max_edge
    };
    let mut cur_w = crop_w;
    let mut cur_h = crop_h;
    let mut base_rgba = Some(working);
    let mut budget_scaled = false;

    loop {
        let input_rgba = base_rgba.take().unwrap();
        let (rgba, out_w, out_h) = downscale_rgba(input_rgba, cur_w, cur_h, cur_edge);

        let encoded = match format {
            ImageFormat::Jpeg => {
                let mut best = Vec::new();
                for q in [82u8, 72, 60, 48] {
                    best = encode_jpeg_bytes(&rgba, out_w, out_h, q)?;
                    if best.len() <= budget {
                        break;
                    }
                }
                best
            }
            ImageFormat::Png => encode_png_bytes(&rgba, out_w, out_h)?,
        };

        if encoded.len() <= budget || cur_edge <= MIN_ADAPTIVE_EDGE || out_w.max(out_h) <= MIN_ADAPTIVE_EDGE {
            let meta = ImageMeta {
                width: out_w,
                height: out_h,
                scale_x: crop_w as f64 / out_w as f64,
                scale_y: crop_h as f64 / out_h as f64,
                offset_x,
                offset_y,
                raw_bytes: encoded.len(),
                budget_scaled,
                max_image_bytes: if max_bytes == 0 { 0 } else { max_bytes },
                screenshot_id: next_screenshot_id(),
                is_region: region.is_some(),
                mime_type: format.mime_type().to_string(),
            };
            return Ok((STANDARD.encode(&encoded), meta));
        }

        budget_scaled = true;
        cur_edge = (((out_w.max(out_h) as f64) * 0.8).round() as u32).max(MIN_ADAPTIVE_EDGE);
        cur_w = out_w;
        cur_h = out_h;
        base_rgba = Some(rgba);
    }
}

pub fn capture_to_encoded_png(
    bgra: Vec<u8>,
    src_w: u32,
    src_h: u32,
    max_edge: u32,
) -> Result<(String, ImageMeta)> {
    capture_to_encoded_image(
        bgra,
        src_w,
        src_h,
        max_edge,
        ImageFormat::Png,
        usize::MAX,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscales_and_encodes_valid_png_with_accurate_scale() {
        let src_w = 2560u32;
        let src_h = 1440u32;
        let mut bgra = vec![0u8; (src_w as usize) * (src_h as usize) * 4];
        for px in bgra.as_chunks_mut::<4>().0 {
            px[0] = 200; // B
            px[1] = 100; // G
            px[2] = 50; // R
            px[3] = 0; // A (GDI often leaves 0)
        }

        let (b64, meta) = capture_to_encoded_png(bgra, src_w, src_h, 1280).unwrap();
        assert_eq!(meta.width, 1280);
        assert_eq!(meta.height, 720);
        assert!((meta.scale_x - 2.0).abs() < 1e-6);
        assert!((meta.scale_y - 2.0).abs() < 1e-6);

        let raw_png = STANDARD.decode(&b64).unwrap();
        let decoder = png::Decoder::new(std::io::Cursor::new(&raw_png));
        let reader = decoder.read_info().unwrap();
        let info = reader.info();
        assert_eq!(info.width, 1280);
        assert_eq!(info.height, 720);
    }

    #[test]
    fn rejects_degenerate_small_windows() {
        let bgra = vec![0u8; 20 * 20 * 4];
        assert!(capture_to_encoded_png(bgra, 20, 20, 1280).is_err());
    }

    #[test]
    fn jpeg_budget_caps_noisy_1080p_and_crop_sets_offset() {
        let src_w = 1920u32;
        let src_h = 1080u32;
        let mut bgra = vec![0u8; (src_w as usize) * (src_h as usize) * 4];
        let mut x: u32 = 0x1234_5678;
        for px in bgra.as_chunks_mut::<4>().0 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            px[0] = (x & 0xff) as u8;
            px[1] = ((x >> 8) & 0xff) as u8;
            px[2] = ((x >> 16) & 0xff) as u8;
            px[3] = 0;
        }

        let (b64, meta) = capture_to_encoded_image(
            bgra.clone(),
            src_w,
            src_h,
            1280,
            ImageFormat::Jpeg,
            DEFAULT_MAX_IMAGE_BYTES,
            None,
        )
        .unwrap();
        let raw_jpg = STANDARD.decode(&b64).unwrap();
        assert_eq!(meta.mime_type, "image/jpeg");
        assert!(
            raw_jpg.len() <= DEFAULT_MAX_IMAGE_BYTES || meta.width.max(meta.height) <= MIN_ADAPTIVE_EDGE,
            "raw jpeg bytes: {}, dims: {}x{}",
            raw_jpg.len(),
            meta.width,
            meta.height
        );

        let region = Rect {
            x: 100.0,
            y: 200.0,
            width: 400.0,
            height: 300.0,
        };
        let (_crop_b64, crop_meta) = capture_to_encoded_image(
            bgra,
            src_w,
            src_h,
            1280,
            ImageFormat::Jpeg,
            DEFAULT_MAX_IMAGE_BYTES,
            Some(region),
        )
        .unwrap();
        assert_eq!(crop_meta.width, 400);
        assert_eq!(crop_meta.height, 300);
        assert!((crop_meta.offset_x - 100.0).abs() < 1e-6);
        assert!((crop_meta.offset_y - 200.0).abs() < 1e-6);
        assert!((crop_meta.scale_x - 1.0).abs() < 1e-6);
        assert!((crop_meta.scale_y - 1.0).abs() < 1e-6);
    }
}
