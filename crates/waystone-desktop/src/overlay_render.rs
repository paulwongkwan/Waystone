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
        if hex.len() == 6 || hex.len() == 8 {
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
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_px(px, py, c);
            }
        }
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, c: [u8; 4]) {
        let t = thickness.max(1);
        self.fill_rect(x, y, w, t, c);
        self.fill_rect(x, y + h - t, w, t, c);
        self.fill_rect(x, y + t, t, (h - 2 * t).max(0), c);
        self.fill_rect(x + w - t, y + t, t, (h - 2 * t).max(0), c);
    }

    pub fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, c: [u8; 4]) {
        let r2 = (r as f32) * (r as f32);
        for dy in -r..=r {
            for dx in -r..=r {
                if (dx * dx + dy * dy) as f32 <= r2 {
                    self.blend_px(cx + dx, cy + dy, c);
                }
            }
        }
    }

    pub fn stroke_ellipse(&mut self, cx: f64, cy: f64, rx: f64, ry: f64, thickness: f64, c: [u8; 4]) {
        let rx = rx.max(4.0);
        let ry = ry.max(4.0);
        let min_x = (cx - rx - thickness).floor() as i32;
        let max_x = (cx + rx + thickness).ceil() as i32;
        let min_y = (cy - ry - thickness).floor() as i32;
        let max_y = (cy + ry + thickness).ceil() as i32;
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
        let dx = x1 - x0;
        let dy = y1 - y0;
        let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as usize;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let px = (x0 + dx * t).round() as i32;
            let py = (y0 + dy * t).round() as i32;
            self.fill_circle(px, py, radius.max(1), c);
        }
    }

    pub fn draw_arrow(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, c: [u8; 4]) {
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
    for it in items {
        min_x = min_x.min(it.rect.x);
        min_y = min_y.min(it.rect.y);
        max_x = max_x.max(it.rect.x + it.rect.width);
        max_y = max_y.max(it.rect.y + it.rect.height);
        if let Some((tx, ty)) = it.to_point {
            min_x = min_x.min(tx);
            min_y = min_y.min(ty);
            max_x = max_x.max(tx);
            max_y = max_y.max(ty);
        }
    }
    let ox = (min_x - pad).floor() as i32;
    let oy = (min_y - pad).floor() as i32;
    let w = ((max_x - min_x + pad * 2.0 + 260.0).ceil() as i32).clamp(64, 4096) as u32;
    let h = ((max_y - min_y + pad * 2.0 + 64.0).ceil() as i32).clamp(64, 4096) as u32;
    let mut canvas = OverlayCanvas::new(w, h);

    for it in items {
        let lx = it.rect.x - ox as f64;
        let ly = it.rect.y - oy as f64;
        let lw = it.rect.width.max(12.0);
        let lh = it.rect.height.max(12.0);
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
                let (tx, ty) = it.to_point.unwrap_or((it.rect.x + lw / 2.0, it.rect.y + lh / 2.0));
                canvas.draw_arrow(lx, ly, tx - ox as f64, ty - oy as f64, it.color);
            }
            AnnotationShape::Badge => {
                canvas.stroke_rect(lx.round() as i32, ly.round() as i32, lw.round() as i32, lh.round() as i32, 2, it.color);
            }
        }
        if let Some(step) = it.step {
            let bx = lx.round() as i32;
            let by = (ly.round() as i32 - 10).max(14);
            canvas.fill_circle(bx, by, 13, it.color);
            let txt = step.min(99).to_string();
            let tx = bx - (txt.len() as i32 * 5) / 2;
            canvas.draw_text_5x7(tx, by - 7, &txt, 2, [20, 20, 20, 255]);
        }
        if let Some(ref lbl) = it.label {
            if !lbl.trim().is_empty() {
                let pill_x = lx.round() as i32 + if it.step.is_some() { 18 } else { 0 };
                let pill_y = (ly.round() as i32 - 28).max(4);
                canvas.draw_pill_label(pill_x, pill_y, lbl, it.color);
            }
        }
    }
    Some((ox, oy, canvas))
}

fn glyph_5x7(ch: char) -> [u8; 7] {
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
}
