use anyhow::{bail, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::model::{is_interactive_or_stateful, ElementRecord, ImageMeta, Rect};

/// Context for optional Set-of-Mark (SoM) visual badges rendered onto screenshots.
#[derive(Debug, Clone, Copy)]
pub struct SomOverlayContext<'a> {
    pub elements: &'a [ElementRecord],
    pub window_bounds: Rect,
    pub extra_offset_x: f64,
    pub extra_offset_y: f64,
}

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

fn checked_rgba_len(w: u32, h: u32) -> Option<usize> {
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
}

/// Computes a 64-bit horizontal gradient perceptual dHash (16-char hex) from an RGBA buffer
/// using area-averaged 9x8 tiles to avoid single-pixel aliasing.
pub fn compute_dhash_hex(rgba: &[u8], w: u32, h: u32) -> String {
    if w < 9 || h < 8 || checked_rgba_len(w, h).is_none_or(|need| rgba.len() < need) {
        return String::new();
    }
    let mut luma = [[0u16; 9]; 8];
    for (row_idx, row) in luma.iter_mut().enumerate() {
        let y0 = (row_idx * h as usize) / 8;
        let y1 = (((row_idx + 1) * h as usize) / 8).max(y0 + 1).min(h as usize);
        let sy = ((y1 - y0) / 4).max(1);
        for (col_idx, cell) in row.iter_mut().enumerate() {
            let x0 = (col_idx * w as usize) / 9;
            let x1 = (((col_idx + 1) * w as usize) / 9).max(x0 + 1).min(w as usize);
            let sx = ((x1 - x0) / 4).max(1);
            let mut sum = 0u64;
            let mut cnt = 0u64;
            let mut py = y0;
            while py < y1 {
                let row_off = py * w as usize;
                let mut px = x0;
                while px < x1 {
                    let off = (row_off + px) * 4;
                    let r = rgba[off] as u64;
                    let g = rgba[off + 1] as u64;
                    let b = rgba[off + 2] as u64;
                    sum += (r * 30 + g * 59 + b * 11) / 100;
                    cnt += 1;
                    px += sx;
                }
                py += sy;
            }
            *cell = (sum / cnt.max(1)) as u16;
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

/// Paints solid black rectangles over password/sensitive fields in an RGBA8/BGRA8 buffer.
pub fn mask_password_rects(rgba: &mut [u8], w: u32, h: u32, rects: &[Rect]) {
    if w == 0 || h == 0 || checked_rgba_len(w, h).is_none_or(|need| rgba.len() < need) {
        return;
    }
    for r in rects {
        if !r.x.is_finite() || !r.y.is_finite() || !r.width.is_finite() || !r.height.is_finite() {
            continue;
        }
        let x0 = (r.x.floor() as i64).clamp(0, w as i64) as usize;
        let y0 = (r.y.floor() as i64).clamp(0, h as i64) as usize;
        let x1 = ((r.x + r.width).ceil() as i64).clamp(0, w as i64) as usize;
        let y1 = ((r.y + r.height).ceil() as i64).clamp(0, h as i64) as usize;
        for py in y0..y1 {
            for px in x0..x1 {
                let off = (py * w as usize + px) * 4;
                rgba[off] = 0;
                rgba[off + 1] = 0;
                rgba[off + 2] = 0;
                rgba[off + 3] = 255;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect_rgba(rgba: &mut [u8], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, color: [u8; 4]) {
    if rw <= 0 || rh <= 0 || w == 0 || h == 0 {
        return;
    }
    let x0 = x.max(0).min(w as i32) as usize;
    let y0 = y.max(0).min(h as i32) as usize;
    let x1 = x.saturating_add(rw).max(0).min(w as i32) as usize;
    let y1 = y.saturating_add(rh).max(0).min(h as i32) as usize;
    let sa = color[3] as u32;
    let inv = 255 - sa;
    for py in y0..y1 {
        let row = py * (w as usize);
        for px in x0..x1 {
            let off = (row + px) * 4;
            if sa == 255 {
                rgba[off] = color[0];
                rgba[off + 1] = color[1];
                rgba[off + 2] = color[2];
                rgba[off + 3] = 255;
            } else {
                rgba[off] = ((color[0] as u32 * sa + rgba[off] as u32 * inv + 127) / 255) as u8;
                rgba[off + 1] =
                    ((color[1] as u32 * sa + rgba[off + 1] as u32 * inv + 127) / 255) as u8;
                rgba[off + 2] =
                    ((color[2] as u32 * sa + rgba[off + 2] as u32 * inv + 127) / 255) as u8;
                rgba[off + 3] = 255;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rect_rgba(rgba: &mut [u8], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, color: [u8; 4]) {
    if rw <= 1 || rh <= 1 {
        return;
    }
    fill_rect_rgba(rgba, w, h, x, y, rw, 1, color);
    fill_rect_rgba(rgba, w, h, x, y + rh - 1, rw, 1, color);
    fill_rect_rgba(rgba, w, h, x, y + 1, 1, rh - 2, color);
    fill_rect_rgba(rgba, w, h, x + rw - 1, y + 1, 1, rh - 2, color);
}

#[allow(clippy::too_many_arguments)]
fn draw_text_rgba(rgba: &mut [u8], w: u32, h: u32, mut x: i32, y: i32, text: &str, scale: i32, color: [u8; 4]) {
    let s = scale.max(1);
    for ch in text.chars() {
        let glyph = crate::overlay_render::glyph_5x7(ch);
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if (bits >> (4 - col)) & 1 != 0 {
                    fill_rect_rgba(rgba, w, h, x + col * s, y + (row as i32) * s, s, s, color);
                }
            }
        }
        x += 6 * s;
    }
}

/// Renders crisp, non-overlapping Set-of-Mark (SoM) numbered badges (`1`, `2`, ...) matching
/// `element_index` onto an encoded-resolution RGBA screenshot for interactive/OCR elements.
#[allow(clippy::too_many_arguments)]
pub fn draw_som_overlay_rgba(
    rgba: &mut [u8],
    img_w: u32,
    img_h: u32,
    elements: &[ElementRecord],
    window_bounds: Rect,
    offset_x: f64,
    offset_y: f64,
    scale_x: f64,
    scale_y: f64,
) -> usize {
    if img_w < 32
        || img_h < 32
        || checked_rgba_len(img_w, img_h).is_none_or(|need| rgba.len() < need)
    {
        return 0;
    }
    const PALETTE: [[u8; 4]; 6] = [
        [245, 158, 11, 235], // amber
        [34, 197, 94, 235],  // green
        [59, 130, 246, 235], // blue
        [236, 72, 153, 235], // pink
        [6, 182, 212, 235],  // cyan
        [239, 68, 68, 235],  // red
    ];
    let sx = scale_x.max(0.01);
    let sy = scale_y.max(0.01);
    let iw = img_w as i32;
    let ih = img_h as i32;
    let font_scale = if img_w >= 1100 { 2 } else { 1 };
    let pad_x = if font_scale >= 2 { 4 } else { 2 };
    let pad_y = if font_scale >= 2 { 3 } else { 2 };
    let mut placed_badges: Vec<(i32, i32, i32, i32)> = Vec::new();
    let mut drawn = 0usize;

    for el in elements {
        if drawn >= 120 {
            break;
        }
        if el.is_password || el.is_offscreen || !el.is_enabled {
            continue;
        }
        let include = el.role == "OcrText"
            || is_interactive_or_stateful(&el.role, &el.actions, el.value.as_deref(), el.is_focused);
        if !include {
            continue;
        }
        let Some(b) = el.bounds else {
            continue;
        };
        if !b.is_non_empty() {
            continue;
        }
        // Convert screen-space element bounds into output-image pixel coords
        let lx0 = ((b.x - window_bounds.x - offset_x) / sx).round() as i32;
        let ly0 = ((b.y - window_bounds.y - offset_y) / sy).round() as i32;
        let lw = (b.width / sx).round() as i32;
        let lh = (b.height / sy).round() as i32;
        if lw < 4 || lh < 4 || lx0 + lw <= 0 || ly0 + lh <= 0 || lx0 >= iw || ly0 >= ih {
            continue;
        }
        let accent = PALETTE[el.index % PALETTE.len()];
        let box_color = [accent[0], accent[1], accent[2], 160];
        let cx0 = lx0.clamp(0, iw - 1);
        let cy0 = ly0.clamp(0, ih - 1);
        let cx1 = (lx0 + lw).clamp(cx0 + 1, iw);
        let cy1 = (ly0 + lh).clamp(cy0 + 1, ih);
        stroke_rect_rgba(rgba, img_w, img_h, cx0, cy0, cx1 - cx0, cy1 - cy0, box_color);

        let label = el.index.to_string();
        let text_w = (label.len() as i32) * 6 * font_scale - font_scale;
        let badge_w = text_w + pad_x * 2;
        let badge_h = 7 * font_scale + pad_y * 2;

        // Candidate anchor positions around the element to avoid overlapping prior badges.
        let candidates = [
            (cx0, cy0.saturating_sub(badge_h)),
            (cx0, cy0),
            ((cx1 - badge_w).max(0), cy0.saturating_sub(badge_h)),
            ((cx1 - badge_w).max(0), cy0),
            (cx0, cy1.min(ih - badge_h)),
            (cx0 + (cx1 - cx0 - badge_w) / 2, cy0 + (cy1 - cy0 - badge_h) / 2),
        ];
        let mut chosen: Option<(i32, i32)> = None;
        for (cand_x, cand_y) in candidates {
            let bx = cand_x.clamp(0, (iw - badge_w).max(0));
            let by = cand_y.clamp(0, (ih - badge_h).max(0));
            let overlaps = placed_badges.iter().any(|&(px, py, pw, ph)| {
                bx < px + pw && bx + badge_w > px && by < py + ph && by + badge_h > py
            });
            if !overlaps {
                chosen = Some((bx, by));
                break;
            }
        }
        let (bx, by) = chosen.unwrap_or_else(|| {
            (
                cx0.clamp(0, (iw - badge_w).max(0)),
                cy0.clamp(0, (ih - badge_h).max(0)),
            )
        });
        placed_badges.push((bx, by, badge_w, badge_h));
        fill_rect_rgba(rgba, img_w, img_h, bx, by, badge_w, badge_h, [18, 18, 22, 230]);
        stroke_rect_rgba(rgba, img_w, img_h, bx, by, badge_w, badge_h, accent);
        draw_text_rgba(
            rgba,
            img_w,
            img_h,
            bx + pad_x,
            by + pad_y,
            &label,
            font_scale,
            [255, 255, 255, 255],
        );
        drawn += 1;
    }
    drawn
}

/// Computes a window-local bounding box covering `changed_regions` (with margin) suitable for `diff_crop`.
pub fn compute_diff_crop_rect(
    changed_regions: &[Rect],
    meta: &ImageMeta,
    full_w: u32,
    full_h: u32,
) -> Option<Rect> {
    if changed_regions.is_empty() || full_w < MIN_SCREENSHOT_DIM || full_h < MIN_SCREENSHOT_DIM {
        return None;
    }
    let sx = meta.scale_x.max(0.01);
    let sy = meta.scale_y.max(0.01);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for r in changed_regions {
        let rx0 = meta.offset_x + r.x * sx;
        let ry0 = meta.offset_y + r.y * sy;
        let rx1 = meta.offset_x + (r.x + r.width) * sx;
        let ry1 = meta.offset_y + (r.y + r.height) * sy;
        min_x = min_x.min(rx0);
        min_y = min_y.min(ry0);
        max_x = max_x.max(rx1);
        max_y = max_y.max(ry1);
    }
    let pad = 16.0;
    let x0 = (min_x - pad).floor().clamp(0.0, full_w as f64);
    let y0 = (min_y - pad).floor().clamp(0.0, full_h as f64);
    let x1 = (max_x + pad).ceil().clamp(0.0, full_w as f64);
    let y1 = (max_y + pad).ceil().clamp(0.0, full_h as f64);
    let w = (x1 - x0).max(0.0);
    let h = (y1 - y0).max(0.0);
    if w < MIN_SCREENSHOT_DIM as f64 || h < MIN_SCREENSHOT_DIM as f64 {
        return None;
    }
    Some(Rect { x: x0, y: y0, width: w, height: h })
}

/// Compares two 16x16 luma grids and returns `(changed_regions_in_image_coords, changed_ratio)`.
pub fn compute_changed_regions(
    prev_grid: &[u8],
    curr_grid: &[u8],
    img_w: u32,
    img_h: u32,
    threshold: u8,
) -> (Vec<Rect>, f64) {
    if prev_grid.len() != 256 || curr_grid.len() != 256 || img_w == 0 || img_h == 0 {
        return (Vec::new(), 0.0);
    }
    let tile_w = img_w as f64 / 16.0;
    let tile_h = img_h as f64 / 16.0;
    let mut regions = Vec::new();
    let mut changed = 0usize;
    for gy in 0..16usize {
        for gx in 0..16usize {
            let idx = gy * 16 + gx;
            if prev_grid[idx].abs_diff(curr_grid[idx]) > threshold {
                changed += 1;
                regions.push(Rect {
                    x: (gx as f64 * tile_w).floor(),
                    y: (gy as f64 * tile_h).floor(),
                    width: tile_w.ceil(),
                    height: tile_h.ceil(),
                });
            }
        }
    }
    (regions, changed as f64 / 256.0)
}

/// Computes a 256-byte (16x16) mean-luma grid from an RGBA buffer for fast TOCTOU patch checks.
pub fn compute_luma_grid_16x16(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    if w == 0 || h == 0 || checked_rgba_len(w, h).is_none_or(|need| rgba.len() < need) {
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
    if max_edge == 0
        || src_w.max(src_h) <= max_edge
        || src_w == 0
        || src_h == 0
        || checked_rgba_len(src_w, src_h).is_none_or(|need| src.len() < need)
    {
        return (src, src_w, src_h);
    }
    crop_swizzle_downscale_to_rgba(&src, src_w, src_h, 0, 0, src_w, src_h, max_edge, false)
}

pub fn encode_png_bytes(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        anyhow::bail!("Cannot encode empty PNG ({width}x{height})");
    }
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| anyhow::anyhow!("PNG dimensions overflow ({width}x{height})"))?;
    let expected_rgba = pixel_count
        .checked_mul(4)
        .ok_or_else(|| anyhow::anyhow!("PNG buffer size overflow ({width}x{height})"))?;
    if rgba.len() < expected_rgba {
        anyhow::bail!(
            "RGBA buffer too small for {width}x{height} PNG: got {} bytes, need {expected_rgba}",
            rgba.len()
        );
    }
    // Strip constant opaque alpha and encode 3-byte RGB for ~25% smaller payloads & faster deflate.
    let mut rgb = Vec::with_capacity(pixel_count.saturating_mul(3));
    for px in rgba[..expected_rgba].as_chunks::<4>().0 {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut png_bytes = Vec::with_capacity(pixel_count / 4);
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgb)?;
    }
    Ok(png_bytes)
}

pub fn encode_png_base64(rgba: &[u8], width: u32, height: u32) -> Result<String> {
    Ok(STANDARD.encode(encode_png_bytes(rgba, width, height)?))
}

pub fn encode_jpeg_bytes(rgba: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>> {
    crate::jpeg_enc::encode_rgba_to_jpeg(rgba, width, height, quality)
}

/// Encodes an RGBA8 buffer preserving its alpha channel (used for transparent overlays).
#[allow(dead_code)]
pub fn encode_rgba_png_bytes(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        anyhow::bail!("Cannot encode empty PNG ({width}x{height})");
    }
    let expected_rgba = checked_rgba_len(width, height)
        .ok_or_else(|| anyhow::anyhow!("PNG dimensions overflow ({width}x{height})"))?;
    if rgba.len() < expected_rgba {
        anyhow::bail!(
            "RGBA buffer too small for {width}x{height} PNG: got {} bytes, need {expected_rgba}",
            rgba.len()
        );
    }
    let mut png_bytes = Vec::with_capacity(expected_rgba / 8);
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgba[..expected_rgba])?;
    }
    Ok(png_bytes)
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
    capture_slice_to_encoded_image_with_som(
        pixels,
        src_w,
        src_h,
        max_edge,
        format,
        max_bytes,
        region,
        is_bgra,
        None,
    )
}

/// Zero-copy entry point with optional Set-of-Mark (SoM) numbered element overlay rendered
/// after downscaling (while computing perceptual dHash and TOCTOU luma grids on clean pixels).
#[allow(clippy::too_many_arguments)]
pub fn capture_slice_to_encoded_image_with_som(
    pixels: &[u8],
    src_w: u32,
    src_h: u32,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
    is_bgra: bool,
    som: Option<&SomOverlayContext<'_>>,
) -> Result<(String, ImageMeta)> {
    let area = (src_w as u64) * (src_h as u64);
    if src_w < MIN_SCREENSHOT_DIM || src_h < MIN_SCREENSHOT_DIM || area < MIN_SCREENSHOT_AREA {
        bail!("Screenshot or crop region is too small ({src_w}x{src_h}; minimum {MIN_SCREENSHOT_DIM}x{MIN_SCREENSHOT_DIM} and area >= {MIN_SCREENSHOT_AREA} px)");
    }
    let expected = checked_rgba_len(src_w, src_h)
        .ok_or_else(|| anyhow::anyhow!("Screenshot dimensions overflow ({src_w}x{src_h})"))?;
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

        let encode_buf = if let Some(som_ctx) = som {
            let mut annotated = rgba.clone();
            let sx = crop_w as f64 / out_w as f64;
            let sy = crop_h as f64 / out_h as f64;
            draw_som_overlay_rgba(
                &mut annotated,
                out_w,
                out_h,
                som_ctx.elements,
                som_ctx.window_bounds,
                offset_x + som_ctx.extra_offset_x,
                offset_y + som_ctx.extra_offset_y,
                sx,
                sy,
            );
            Some(annotated)
        } else {
            None
        };
        let encode_slice: &[u8] = encode_buf.as_deref().unwrap_or(&rgba);

        let encoded = match format {
            ImageFormat::Jpeg => {
                let mut best = encode_jpeg_bytes(encode_slice, out_w, out_h, 80)?;
                if best.len() > budget {
                    best = encode_jpeg_bytes(encode_slice, out_w, out_h, 50)?;
                }
                best
            }
            ImageFormat::Png => encode_png_bytes(encode_slice, out_w, out_h)?,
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
                changed_regions: Vec::new(),
                changed_ratio: None,
                patch_grid,
            };
            return Ok((STANDARD.encode(&encoded), meta));
        }

        budget_scaled = true;
        // Single-step budget scaling estimate using sqrt(budget / encoded.len()) with 0.92 safety margin.
        let ratio = ((budget as f64 / encoded.len().max(1) as f64).sqrt() * 0.92).clamp(0.35, 0.85);
        let next_edge = ((out_w.max(out_h) as f64 * ratio).round() as u32).max(MIN_ADAPTIVE_EDGE);
        cur_edge = if next_edge >= out_w.max(out_h) {
            (out_w.max(out_h).saturating_sub(32)).max(MIN_ADAPTIVE_EDGE)
        } else {
            next_edge
        };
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

    #[test]
    fn mask_password_rects_and_diff_crop_work_safely() {
        let mut buf = vec![200u8; 32 * 32 * 4];
        mask_password_rects(
            &mut buf,
            32,
            32,
            &[
                Rect { x: 4.0, y: 4.0, width: 8.0, height: 8.0 },
                Rect { x: f64::NAN, y: 0.0, width: 10.0, height: 10.0 },
            ],
        );
        let inside = (6 * 32 + 6) * 4;
        assert_eq!(&buf[inside..inside + 4], &[0, 0, 0, 255]);
        let outside = (2 * 32 + 2) * 4;
        assert_eq!(buf[outside], 200);

        let meta = ImageMeta {
            width: 640,
            height: 360,
            scale_x: 2.0,
            scale_y: 2.0,
            offset_x: 0.0,
            offset_y: 0.0,
            raw_bytes: 0,
            budget_scaled: false,
            max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
            screenshot_id: "ss-1".into(),
            is_region: false,
            mime_type: "image/jpeg".into(),
            image_hash: String::new(),
            changed_regions: vec![],
            changed_ratio: None,
            patch_grid: vec![],
        };
        let crop = compute_diff_crop_rect(
            &[Rect { x: 40.0, y: 20.0, width: 40.0, height: 22.0 }],
            &meta,
            1280,
            720,
        )
        .unwrap();
        assert_eq!(crop.x, 64.0);
        assert_eq!(crop.y, 24.0);
        assert!(crop.width >= 80.0 && crop.height >= 44.0);
    }
}
