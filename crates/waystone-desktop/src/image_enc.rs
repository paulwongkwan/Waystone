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

/// Computes a 64-bit horizontal gradient perceptual dHash (16-char hex) from an RGBA buffer.
pub fn compute_dhash_hex(rgba: &[u8], w: u32, h: u32) -> String {
    if w < 9 || h < 8 || rgba.len() < (w as usize) * (h as usize) * 4 {
        return String::new();
    }
    let mut luma = [[0u16; 9]; 8];
    for (row_idx, row) in luma.iter_mut().enumerate() {
        let py = (((row_idx * 2 + 1) * h as usize) / 16).min(h as usize - 1);
        let row_off = py * w as usize;
        for (col_idx, cell) in row.iter_mut().enumerate() {
            let px = (((col_idx * 2 + 1) * w as usize) / 18).min(w as usize - 1);
            let off = (row_off + px) * 4;
            let r = rgba[off] as u16;
            let g = rgba[off + 1] as u16;
            let b = rgba[off + 2] as u16;
            *cell = (r * 30 + g * 59 + b * 11) / 100;
        }
    }
    let mut bits = 0u64;
    let mut bit_idx = 0u32;
    for row in &luma {
        for col_idx in 0..8 {
            if row[col_idx] > row[col_idx + 1] {
                bits |= 1u64 << bit_idx;
            }
            bit_idx += 1;
        }
    }
    format!("{bits:016x}")
}

/// Computes a 256-byte (16x16) mean-luma grid from an RGBA buffer for fast TOCTOU patch checks.
pub fn compute_luma_grid_16x16(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
        return Vec::new();
    }
    let mut grid = Vec::with_capacity(256);
    for gy in 0..16usize {
        let y0 = (gy * h as usize) / 16;
        let y1 = (((gy + 1) * h as usize) / 16).max(y0 + 1).min(h as usize);
        for gx in 0..16usize {
            let x0 = (gx * w as usize) / 16;
            let x1 = (((gx + 1) * w as usize) / 16).max(x0 + 1).min(w as usize);
            let mut sum = 0u64;
            let mut count = 0u64;
            let step_y = ((y1 - y0) / 4).max(1);
            let step_x = ((x1 - x0) / 4).max(1);
            let mut py = y0;
            while py < y1 {
                let mut px = x0;
                while px < x1 {
                    let off = (py * w as usize + px) * 4;
                    let l = (rgba[off] as u64 * 30 + rgba[off + 1] as u64 * 59 + rgba[off + 2] as u64 * 11) / 100;
                    sum += l;
                    count += 1;
                    px += step_x;
                }
                py += step_y;
            }
            grid.push((sum / count.max(1)) as u8);
        }
    }
    grid
}

/// Checks whether `live_cell_luma` matches the cached 16x16 luma grid at `(norm_x, norm_y)` in `[0.0, 1.0]`,
/// allowing a 3x3 neighborhood tolerance for sub-pixel/anti-aliasing shifts.
pub fn patch_cell_matches(grid: &[u8], norm_x: f64, norm_y: f64, live_cell_luma: u8, max_diff: u8) -> bool {
    if grid.len() != 256 {
        return true;
    }
    let gx = ((norm_x.clamp(0.0, 0.999) * 16.0).floor() as isize).clamp(0, 15);
    let gy = ((norm_y.clamp(0.0, 0.999) * 16.0).floor() as isize).clamp(0, 15);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let nx = gx + dx;
            let ny = gy + dy;
            if (0..16).contains(&nx) && (0..16).contains(&ny) {
                let expected = grid[(ny as usize) * 16 + (nx as usize)];
                if expected.abs_diff(live_cell_luma) <= max_diff {
                    return true;
                }
            }
        }
    }
    false
}

/// Converts BGRA pixels in place to opaque RGBA pixels.
pub fn bgra_to_rgba_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
}

/// Single-pass fixed-point crop, optional BGRA->RGBA swizzle, and bilinear downscaler.
#[allow(clippy::too_many_arguments)]
fn crop_swizzle_downscale_to_rgba(
    src: &[u8],
    src_w: u32,
    _src_h: u32,
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    max_edge: u32,
    is_bgra: bool,
) -> (Vec<u8>, u32, u32) {
    let long = crop_w.max(crop_h);
    let (dst_w, dst_h) = if max_edge == 0 || long <= max_edge {
        (crop_w, crop_h)
    } else {
        let dw = ((crop_w as u64 * max_edge as u64 + (long as u64 / 2)) / long as u64).max(1) as u32;
        let dh = ((crop_h as u64 * max_edge as u64 + (long as u64 / 2)) / long as u64).max(1) as u32;
        (dw, dh)
    };

    let sw = src_w as usize;
    let cw = crop_w as usize;
    let ch = crop_h as usize;
    let cx0 = crop_x as usize;
    let cy0 = crop_y as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut dst = vec![0u8; dw * dh * 4];

    if dst_w == crop_w && dst_h == crop_h {
        let row_bytes = cw * 4;
        for row in 0..ch {
            let s_off = ((cy0 + row) * sw + cx0) * 4;
            let d_off = row * row_bytes;
            let s_row = &src[s_off..s_off + row_bytes];
            let d_row = &mut dst[d_off..d_off + row_bytes];
            if is_bgra {
                for (sp, dp) in s_row.as_chunks::<4>().0.iter().zip(d_row.as_chunks_mut::<4>().0) {
                    dp[0] = sp[2];
                    dp[1] = sp[1];
                    dp[2] = sp[0];
                    dp[3] = 255;
                }
            } else {
                d_row.copy_from_slice(s_row);
            }
        }
        return (dst, dst_w, dst_h);
    }

    // Precompute horizontal fixed-point sample coordinates (8-bit weight 0..=256)
    let mut x0_tab = Vec::with_capacity(dw);
    let mut x1_tab = Vec::with_capacity(dw);
    let mut wx_tab = Vec::with_capacity(dw);
    for dx in 0..dw {
        let num = (2 * dx + 1) * cw;
        let den = 2 * dw;
        // fx_256 = (num * 256 / den) - 128
        let fx_256 = ((num as isize) * 256 / (den as isize)) - 128;
        if fx_256 <= 0 {
            x0_tab.push(cx0);
            x1_tab.push(cx0);
            wx_tab.push(0u32);
        } else {
            let x0 = (fx_256 as usize >> 8).min(cw - 1);
            let x1 = (x0 + 1).min(cw - 1);
            let wx = (fx_256 as u32) & 0xFF;
            x0_tab.push(cx0 + x0);
            x1_tab.push(cx0 + x1);
            wx_tab.push(wx);
        }
    }

    let (r_i, g_i, b_i) = if is_bgra { (2, 1, 0) } else { (0, 1, 2) };
    for dy in 0..dh {
        let num = (2 * dy + 1) * ch;
        let den = 2 * dh;
        let fy_256 = ((num as isize) * 256 / (den as isize)) - 128;
        let (y0, y1, wy) = if fy_256 <= 0 {
            (cy0, cy0, 0u32)
        } else {
            let y0 = (fy_256 as usize >> 8).min(ch - 1);
            let y1 = (y0 + 1).min(ch - 1);
            (cy0 + y0, cy0 + y1, (fy_256 as u32) & 0xFF)
        };
        let inv_wy = 256 - wy;
        let row0 = &src[y0 * sw * 4..];
        let row1 = &src[y1 * sw * 4..];
        let dst_row = &mut dst[dy * dw * 4..(dy + 1) * dw * 4];

        for dx in 0..dw {
            let i00 = x0_tab[dx] * 4;
            let i10 = x1_tab[dx] * 4;
            let wx = wx_tab[dx];
            let inv_wx = 256 - wx;
            let out_i = dx * 4;

            for (dst_c, src_c) in [(0usize, r_i), (1, g_i), (2, b_i)] {
                let p00 = row0[i00 + src_c] as u32;
                let p10 = row0[i10 + src_c] as u32;
                let p01 = row1[i00 + src_c] as u32;
                let p11 = row1[i10 + src_c] as u32;
                let top = p00 * inv_wx + p10 * wx;
                let bot = p01 * inv_wx + p11 * wx;
                dst_row[out_i + dst_c] = ((top * inv_wy + bot * wy + 32768) >> 16).min(255) as u8;
            }
            dst_row[out_i + 3] = 255;
        }
    }

    (dst, dst_w, dst_h)
}

/// Fast integer bilinear downscaler for RGBA buffers.
/// Returns `(pixels, out_w, out_h)` without copying if no downscaling is needed.
pub fn downscale_rgba(src: Vec<u8>, src_w: u32, src_h: u32, max_edge: u32) -> (Vec<u8>, u32, u32) {
    if max_edge == 0 || src_w.max(src_h) <= max_edge || src_w == 0 || src_h == 0 {
        return (src, src_w, src_h);
    }
    crop_swizzle_downscale_to_rgba(&src, src_w, src_h, 0, 0, src_w, src_h, max_edge, false)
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
    Ok(crate::jpeg_enc::encode_rgba_to_jpeg(rgba, width, height, quality))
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
    capture_slice_to_encoded_image(
        &bgra,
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
    capture_slice_to_encoded_image(
        &rgba,
        src_w,
        src_h,
        max_edge,
        format,
        max_bytes,
        region,
        false,
    )
}

/// Zero-copy entry point for GDI/X11 pixel slices: crops, swizzles, and downscales in one pass.
#[allow(clippy::too_many_arguments)]
pub fn capture_slice_to_encoded_image(
    pixels: &[u8],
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
    if pixels.len() < expected {
        bail!(
            "Screenshot buffer too small: got {} bytes, expected {expected}",
            pixels.len()
        );
    }
    let slice = &pixels[..expected];

    let (crop_x, crop_y, crop_w, crop_h, offset_x, offset_y) = if let Some(reg) = region {
        let rx = (reg.x.floor() as i64).clamp(0, src_w as i64) as u32;
        let ry = (reg.y.floor() as i64).clamp(0, src_h as i64) as u32;
        let rx2 = ((reg.x + reg.width).ceil() as i64).clamp(0, src_w as i64) as u32;
        let ry2 = ((reg.y + reg.height).ceil() as i64).clamp(0, src_h as i64) as u32;
        let cw = rx2.saturating_sub(rx);
        let ch = ry2.saturating_sub(ry);
        if cw < MIN_SCREENSHOT_DIM || ch < MIN_SCREENSHOT_DIM {
            bail!("Requested crop region is too small or outside window ({cw}x{ch})");
        }
        (rx, ry, cw, ch, rx as f64, ry as f64)
    } else {
        (0, 0, src_w, src_h, 0.0, 0.0)
    };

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
    let mut budget_scaled = false;
    let mut working_rgba: Option<(Vec<u8>, u32, u32)> = None;

    loop {
        let (rgba, out_w, out_h) = match working_rgba.take() {
            None => crop_swizzle_downscale_to_rgba(
                slice,
                src_w,
                src_h,
                crop_x,
                crop_y,
                crop_w,
                crop_h,
                cur_edge,
                is_bgra,
            ),
            Some((prev, pw, ph)) => downscale_rgba(prev, pw, ph, cur_edge),
        };

        let encoded = match format {
            ImageFormat::Jpeg => {
                let mut best = encode_jpeg_bytes(&rgba, out_w, out_h, 80)?;
                if best.len() > budget {
                    best = encode_jpeg_bytes(&rgba, out_w, out_h, 50)?;
                }
                best
            }
            ImageFormat::Png => encode_png_bytes(&rgba, out_w, out_h)?,
        };

        if encoded.len() <= budget || cur_edge <= MIN_ADAPTIVE_EDGE || out_w.max(out_h) <= MIN_ADAPTIVE_EDGE {
            let image_hash = compute_dhash_hex(&rgba, out_w, out_h);
            let patch_grid = compute_luma_grid_16x16(&rgba, out_w, out_h);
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
                image_hash,
                patch_grid,
            };
            return Ok((STANDARD.encode(&encoded), meta));
        }

        budget_scaled = true;
        cur_edge = (((out_w.max(out_h) as f64) * 0.8).round() as u32).max(MIN_ADAPTIVE_EDGE);
        working_rgba = Some((rgba, out_w, out_h));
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
        assert_eq!(crop_meta.image_hash.len(), 16);
        assert_eq!(crop_meta.patch_grid.len(), 256);
    }

    #[test]
    fn dhash_and_luma_grid_detect_visual_changes() {
        let mut a = vec![20u8; 64 * 64 * 4];
        for px in a.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let mut b = a.clone();
        // Flip top-left quadrant to bright white
        for y in 0..32 {
            for x in 0..32 {
                let off = (y * 64 + x) * 4;
                b[off] = 240;
                b[off + 1] = 240;
                b[off + 2] = 240;
            }
        }
        assert_ne!(compute_dhash_hex(&a, 64, 64), compute_dhash_hex(&b, 64, 64));
        let grid = compute_luma_grid_16x16(&a, 64, 64);
        assert!(patch_cell_matches(&grid, 0.25, 0.25, 22, 24));
        assert!(!patch_cell_matches(&grid, 0.25, 0.25, 240, 24));
    }
}
