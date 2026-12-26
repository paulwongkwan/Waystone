use crate::model::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationShape {
    Box,
    Circle,
    Arrow,
    Badge,
}

impl AnnotationShape {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("circle") | Some("ellipse") => Self::Circle,
            Some("arrow") | Some("line") => Self::Arrow,
            Some("badge") | Some("step") => Self::Badge,
            _ => Self::Box,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedAnnotation {
    pub shape: AnnotationShape,
    pub rect: Rect,
    pub to_point: Option<(f64, f64)>,
    pub label: Option<String>,
    pub step: Option<u32>,
    pub color: [u8; 4], // BGRA
}

/// Parses named colors or `#RRGGBB` / `#RRGGBBAA` into `[B, G, R, A]`.
pub fn parse_color_bgra(raw: Option<&str>) -> [u8; 4] {
    let s = raw.unwrap_or("amber").trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.is_ascii() && (hex.len() == 6 || hex.len() == 8) {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                let a = if hex.len() == 8 {
                    u8::from_str_radix(&hex[6..8], 16).unwrap_or(235)
                } else {
                    235
                };
                return [b, g, r, a];
            }
        }
    }
    match s.to_ascii_lowercase().as_str() {
        "red" => [68, 68, 239, 235],
        "green" => [94, 197, 34, 235],
        "blue" => [246, 130, 59, 235],
        "cyan" => [212, 182, 6, 235],
        "magenta" | "pink" => [153, 72, 236, 235],
        "orange" => [22, 115, 249, 235],
        "white" => [255, 255, 255, 235],
        _ => [11, 158, 245, 235], // amber
    }
}

/// Software premultiplied-BGRA canvas for click-through on-screen annotations.
pub struct OverlayCanvas {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl OverlayCanvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            bgra: vec![0u8; (width as usize) * (height as usize) * 4],
        }
    }

    fn blend_px(&mut self, x: i32, y: i32, c: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let sa = c[3] as u32;
        if sa == 0 {
            return;
        }
        let off = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        if sa == 255 {
            self.bgra[off..off + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            return;
        }
        let inv = 255 - sa;
        // Premultiplied integer alpha composite: (src * sa + dst * (255 - sa) + 127) / 255
        for ch in 0..3 {
            let v = (c[ch] as u32 * sa + self.bgra[off + ch] as u32 * inv + 127) / 255;
            self.bgra[off + ch] = v.min(255) as u8;
        }
        let out_a = sa + (self.bgra[off + 3] as u32 * inv + 127) / 255;
        self.bgra[off + 3] = out_a.min(255) as u8;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: [u8; 4]) {
        if w <= 0 || h <= 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.width as i32);
        let y1 = y.saturating_add(h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_px(px, py, c);
            }
        }
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, c: [u8; 4]) {
        if w <= 0 || h <= 0 {
            return;
        }
        let t = thickness.clamp(1, 64);
        let side_h = h.saturating_sub(t.saturating_mul(2)).max(0);
        self.fill_rect(x, y, w, t, c);
        self.fill_rect(x, y.saturating_add(h).saturating_sub(t), w, t, c);
        self.fill_rect(x, y.saturating_add(t), t, side_h, c);
        self.fill_rect(x.saturating_add(w).saturating_sub(t), y.saturating_add(t), t, side_h, c);
    }

    pub fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, c: [u8; 4]) {
        if r <= 0 || self.width == 0 || self.height == 0 {
            return;
        }
        let r = r.min(4096);
        let w_max = (self.width as i32) - 1;
        let h_max = (self.height as i32) - 1;
        let raw_min_x = (cx as i64) - (r as i64);
        let raw_max_x = (cx as i64) + (r as i64);
        let raw_min_y = (cy as i64) - (r as i64);
        let raw_max_y = (cy as i64) + (r as i64);
        if raw_max_x < 0 || raw_min_x > w_max as i64 || raw_max_y < 0 || raw_min_y > h_max as i64 {
            return;
        }
        let min_x = raw_min_x.clamp(0, w_max as i64) as i32;
        let max_x = raw_max_x.clamp(0, w_max as i64) as i32;
        let min_y = raw_min_y.clamp(0, h_max as i64) as i32;
        let max_y = raw_max_y.clamp(0, h_max as i64) as i32;
        let r2 = (r as i64) * (r as i64);
        for py in min_y..=max_y {
            let dy = (py as i64) - (cy as i64);
            let dy2 = dy * dy;
            for px in min_x..=max_x {
                let dx = (px as i64) - (cx as i64);
                if dx * dx + dy2 <= r2 {
                    self.blend_px(px, py, c);
                }
            }
        }
    }

    pub fn stroke_ellipse(&mut self, cx: f64, cy: f64, rx: f64, ry: f64, thickness: f64, c: [u8; 4]) {
        if !cx.is_finite()
            || !cy.is_finite()
            || !rx.is_finite()
            || !ry.is_finite()
            || !thickness.is_finite()
            || self.width == 0
            || self.height == 0
        {
            return;
        }
        let rx = rx.max(4.0);
        let ry = ry.max(4.0);
        let thickness = thickness.clamp(1.0, 64.0);
        let raw_min_x = (cx - rx - thickness).floor();
        let raw_max_x = (cx + rx + thickness).ceil();
        let raw_min_y = (cy - ry - thickness).floor();
        let raw_max_y = (cy + ry + thickness).ceil();
        if !raw_min_x.is_finite()
            || !raw_max_x.is_finite()
            || !raw_min_y.is_finite()
            || !raw_max_y.is_finite()
        {
            return;
        }
        let w_max = (self.width as i32) - 1;
        let h_max = (self.height as i32) - 1;
        if raw_max_x < 0.0
            || raw_min_x > w_max as f64
            || raw_max_y < 0.0
            || raw_min_y > h_max as f64
        {
            return;
        }
        let min_x = (raw_min_x as i64).clamp(0, w_max as i64) as i32;
        let max_x = (raw_max_x as i64).clamp(0, w_max as i64) as i32;
        let min_y = (raw_min_y as i64).clamp(0, h_max as i64) as i32;
        let max_y = (raw_max_y as i64).clamp(0, h_max as i64) as i32;
        let min_r = rx.min(ry);
        let max_err = thickness * 0.65;
        let norm_band = max_err / min_r;
        let low_sq = (1.0 - norm_band).max(0.0).powi(2);
        let high_sq = (1.0 + norm_band).powi(2);
        for py in min_y..=max_y {
            let ny = (py as f64 - cy) / ry;
            let ny2 = ny * ny;
            for px in min_x..=max_x {
                let nx = (px as f64 - cx) / rx;
                let n2 = nx * nx + ny2;
                if n2 >= low_sq && n2 <= high_sq {
                    let approx_px_err = ((n2.sqrt() - 1.0) * min_r).abs();
                    if approx_px_err <= max_err {
                        self.blend_px(px, py, c);
                    }
                }
            }
        }
    }

    pub fn draw_line_thick(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, radius: i32, c: [u8; 4]) {
        if !x0.is_finite()
            || !y0.is_finite()
            || !x1.is_finite()
            || !y1.is_finite()
            || self.width == 0
            || self.height == 0
        {
            return;
        }
        let r = radius.clamp(1, 64);
        let pad = r as f64 + 1.0;
        let Some((cx0, cy0, cx1, cy1)) = clip_segment_to_rect(
            x0,
            y0,
            x1,
            y1,
            -pad,
            -pad,
            (self.width as f64) + pad,
            (self.height as f64) + pad,
        ) else {
            return;
        };
        let dx = cx1 - cx0;
        let dy = cy1 - cy0;
        let steps = (dx.abs().max(dy.abs()).ceil().max(1.0) as usize).min(8192);
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let px = (cx0 + dx * t).round() as i32;
            let py = (cy0 + dy * t).round() as i32;
            self.fill_circle(px, py, r, c);
        }
    }

    pub fn draw_arrow(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, c: [u8; 4]) {
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            return;
        }
        self.draw_line_thick(x0, y0, x1, y1, 2, c);
        let angle = (y1 - y0).atan2(x1 - x0);
        let head_len = 14.0;
        for delta in [-0.45_f64, 0.45_f64] {
            let hx = x1 - head_len * (angle + delta).cos();
            let hy = y1 - head_len * (angle + delta).sin();
            self.draw_line_thick(x1, y1, hx, hy, 2, c);
        }
    }

    pub fn draw_text_5x7(&mut self, mut x: i32, y: i32, text: &str, scale: i32, c: [u8; 4]) {
        let s = scale.max(1);
        for ch in text.chars() {
            let glyph = glyph_5x7(ch);
            for (row, bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits >> (4 - col)) & 1 != 0 {
                        self.fill_rect(x + col * s, y + (row as i32) * s, s, s, c);
                    }
                }
            }
            x += 6 * s;
        }
    }

    pub fn draw_pill_label(&mut self, x: i32, y: i32, text: &str, bg: [u8; 4]) {
        let shown: String = text.chars().take(42).collect();
        let scale = 2;
        let text_w = (shown.chars().count() as i32) * 6 * scale;
        let pill_w = text_w + 12;
        let pill_h = 7 * scale + 10;
        let px = x.clamp(0, (self.width as i32 - pill_w).max(0));
        let py = y.clamp(0, (self.height as i32 - pill_h).max(0));
        self.fill_rect(px, py, pill_w, pill_h, [24, 24, 28, 225]);
        self.stroke_rect(px, py, pill_w, pill_h, 1, bg);
        self.draw_text_5x7(px + 6, py + 5, &shown, scale, [255, 255, 255, 255]);
    }
}

/// Liang-Barsky segment clipping against `[xmin, xmax] x [ymin, ymax]`.
#[allow(clippy::too_many_arguments)]
fn clip_segment_to_rect(
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    xmin: f64,
    ymin: f64,
    xmax: f64,
    ymax: f64,
) -> Option<(f64, f64, f64, f64)> {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (p, q) in [
        (-dx, x0 - xmin),
        (dx, xmax - x0),
        (-dy, y0 - ymin),
        (dy, ymax - y0),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    if t0 > t1 {
        return None;
    }
    Some((x0 + t0 * dx, y0 + t0 * dy, x0 + t1 * dx, y0 + t1 * dy))
}

/// Computes the virtual-desktop bounding box and renders all annotations into a single premultiplied-BGRA canvas.
pub fn render_annotations(items: &[ResolvedAnnotation]) -> Option<(i32, i32, OverlayCanvas)> {
    if items.is_empty() {
        return None;
    }
    let pad = 48.0;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut any_valid = false;
    for it in items {
        if !it.rect.x.is_finite()
            || !it.rect.y.is_finite()
            || !it.rect.width.is_finite()
            || !it.rect.height.is_finite()
        {
            continue;
        }
        any_valid = true;
        min_x = min_x.min(it.rect.x);
        min_y = min_y.min(it.rect.y);
        max_x = max_x.max(it.rect.x + it.rect.width);
        max_y = max_y.max(it.rect.y + it.rect.height);
        if let Some((tx, ty)) = it.to_point {
            if tx.is_finite() && ty.is_finite() {
                min_x = min_x.min(tx);
                min_y = min_y.min(ty);
                max_x = max_x.max(tx);
                max_y = max_y.max(ty);
            }
        }
    }
    if !any_valid {
        return None;
    }
    let ox = ((min_x - pad).floor() as i64).clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32;
    let oy = ((min_y - pad).floor() as i64).clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32;
    let span_w = (max_x - min_x + pad * 2.0 + 260.0).ceil();
    let span_h = (max_y - min_y + pad * 2.0 + 64.0).ceil();
    let w = if span_w.is_finite() {
        (span_w as i64).clamp(64, 4096) as u32
    } else {
        4096
    };
    let h = if span_h.is_finite() {
        (span_h as i64).clamp(64, 4096) as u32
    } else {
        4096
    };
    let mut canvas = OverlayCanvas::new(w, h);

    for it in items {
        if !it.rect.x.is_finite()
            || !it.rect.y.is_finite()
            || !it.rect.width.is_finite()
            || !it.rect.height.is_finite()
        {
            continue;
        }
        let lx = it.rect.x - ox as f64;
        let ly = it.rect.y - oy as f64;
        let lw = it.rect.width.clamp(12.0, 16384.0);
        let lh = it.rect.height.clamp(12.0, 16384.0);
        let fill = [it.color[0], it.color[1], it.color[2], 42];
        match it.shape {
            AnnotationShape::Box => {
                canvas.fill_rect(lx.round() as i32, ly.round() as i32, lw.round() as i32, lh.round() as i32, fill);
                canvas.stroke_rect(lx.round() as i32, ly.round() as i32, lw.round() as i32, lh.round() as i32, 3, it.color);
            }
            AnnotationShape::Circle => {
                canvas.stroke_ellipse(lx + lw / 2.0, ly + lh / 2.0, lw / 2.0, lh / 2.0, 3.0, it.color);
            }
            AnnotationShape::Arrow => {
                let (tx, ty) = it
                    .to_point
                    .filter(|(x, y)| x.is_finite() && y.is_finite())
                    .unwrap_or((it.rect.x + lw / 2.0, it.rect.y + lh / 2.0));
                canvas.draw_arrow(lx, ly, tx - ox as f64, ty - oy as f64, it.color);
            }
            AnnotationShape::Badge => {
                canvas.stroke_rect(lx.round() as i32, ly.round() as i32, lw.round() as i32, lh.round() as i32, 2, it.color);
            }
        }
        if let Some(step) = it.step {
            let bx = lx.round() as i32;
            let by = (ly.round() as i32).saturating_sub(10).max(14);
            canvas.fill_circle(bx, by, 13, it.color);
            let txt = step.min(99).to_string();
            let tx = bx.saturating_sub((txt.len() as i32 * 5) / 2);
            canvas.draw_text_5x7(tx, by.saturating_sub(7), &txt, 2, [20, 20, 20, 255]);
        }
        if let Some(ref lbl) = it.label {
            if !lbl.trim().is_empty() {
                let pill_x = (lx.round() as i32).saturating_add(if it.step.is_some() { 18 } else { 0 });
                let pill_y = (ly.round() as i32).saturating_sub(28).max(4);
                canvas.draw_pill_label(pill_x, pill_y, lbl, it.color);
            }
        }
    }
    Some((ox, oy, canvas))
}

pub(crate) fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '?' => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0b00000, 0b00100],
        '/' => [0b00001, 0b00010, 0b00100, 0b00100, 0b01000, 0b10000, 0b00000],
        ' ' => [0b00000; 7],
        _ => [0b00000, 0b01110, 0b01010, 0b01010, 0b01010, 0b01110, 0b00000],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_box_circle_arrow_and_badge_into_nonempty_bgra() {
        let items = vec![
            ResolvedAnnotation {
                shape: AnnotationShape::Box,
                rect: Rect { x: 100.0, y: 100.0, width: 120.0, height: 40.0 },
                to_point: None,
                label: Some("Step 1: Click".into()),
                step: Some(1),
                color: parse_color_bgra(Some("amber")),
            },
            ResolvedAnnotation {
                shape: AnnotationShape::Circle,
                rect: Rect { x: 260.0, y: 160.0, width: 50.0, height: 50.0 },
                to_point: None,
                label: None,
                step: None,
                color: parse_color_bgra(Some("#FF0044")),
            },
            ResolvedAnnotation {
                shape: AnnotationShape::Arrow,
                rect: Rect { x: 120.0, y: 120.0, width: 10.0, height: 10.0 },
                to_point: Some((260.0, 180.0)),
                label: None,
                step: None,
                color: parse_color_bgra(Some("cyan")),
            },
        ];
        let (_ox, _oy, canvas) = render_annotations(&items).unwrap();
        assert!(canvas.bgra.iter().any(|&b| b != 0));
    }

    #[test]
    fn parse_color_bgra_handles_non_ascii_utf8_without_panicking() {
        let amber = parse_color_bgra(Some("amber"));
        // 6-byte and 8-byte multi-byte UTF-8 after '#' must not slice mid-char.
        assert_eq!(parse_color_bgra(Some("#你好")), amber);
        assert_eq!(parse_color_bgra(Some("#🚀✨")), amber);
        assert_eq!(parse_color_bgra(Some("#FF0044")), [0x44, 0x00, 0xFF, 235]);
        assert_eq!(parse_color_bgra(Some("#FF004480")), [0x44, 0x00, 0xFF, 0x80]);
    }

    #[test]
    fn extreme_and_non_finite_geometry_does_not_hang_or_overflow() {
        let mut canvas = OverlayCanvas::new(128, 128);
        canvas.fill_rect(i32::MAX - 5, i32::MAX - 5, 100, 100, [255, 255, 255, 255]);
        canvas.stroke_rect(i32::MAX - 5, i32::MAX - 5, 100, 100, 3, [255, 255, 255, 255]);
        canvas.stroke_ellipse(1e9, 1e9, 1e9, 1e9, 3.0, [0, 255, 0, 255]);
        canvas.stroke_ellipse(64.0, 64.0, 1e9, 1e9, 3.0, [0, 255, 0, 255]);
        canvas.draw_line_thick(10.0, 10.0, 1e12, 1e12, 2, [255, 0, 0, 255]);
        canvas.draw_arrow(10.0, 10.0, 1e12, 1e12, [255, 0, 0, 255]);
        canvas.draw_line_thick(f64::NAN, 0.0, f64::INFINITY, 10.0, 2, [255, 0, 0, 255]);

        let items = vec![ResolvedAnnotation {
            shape: AnnotationShape::Arrow,
            rect: Rect { x: 10.0, y: 10.0, width: 20.0, height: 20.0 },
            to_point: Some((1e12, 1e12)),
            label: Some("Far".into()),
            step: Some(1),
            color: parse_color_bgra(Some("red")),
        }];
        let (_ox, _oy, rendered) = render_annotations(&items).unwrap();
        assert!(rendered.width <= 4096 && rendered.height <= 4096);
    }
}
