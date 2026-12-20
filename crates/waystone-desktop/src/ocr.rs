use crate::image_enc::encode_png_bytes;
use crate::model::{ElementRecord, Rect};
use std::process::Command;

/// Runs optional OS-native / `tesseract` CLI OCR over an RGBA8 buffer and returns `OcrText`
/// `ElementRecord`s in window-relative coordinates. Returns `Vec::new()` gracefully when no
/// OCR engine is available.
pub fn recognize_text_from_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    window_bounds: Rect,
    window_id: i64,
    start_index: usize,
) -> Vec<ElementRecord> {
    if width < 8 || height < 8 || rgba.len() < (width as usize) * (height as usize) * 4 {
        return Vec::new();
    }
    let Ok(png) = encode_png_bytes(rgba, width, height) else {
        return Vec::new();
    };
    run_tesseract_tsv(&png, width, height, window_bounds, window_id, start_index)
}

struct TempPngFile(std::path::PathBuf);

impl Drop for TempPngFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run_tesseract_tsv(
    png_bytes: &[u8],
    img_w: u32,
    img_h: u32,
    window_bounds: Rect,
    window_id: i64,
    start_index: usize,
) -> Vec<ElementRecord> {
    static NEXT_TMP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT_TMP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("ws-ocr-{}-{id}.png", std::process::id()));
    if std::fs::write(&path, png_bytes).is_err() {
        return Vec::new();
    }
    let tmp = TempPngFile(path);
    let mut cmd = Command::new("tesseract");
    cmd.arg(&tmp.0).arg("stdout").arg("--psm").arg("6").arg("tsv");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let tsv = String::from_utf8_lossy(&out.stdout);
    let sx = if img_w > 0 {
        window_bounds.width / img_w as f64
    } else {
        1.0
    };
    let sy = if img_h > 0 {
        window_bounds.height / img_h as f64
    } else {
        1.0
    };
    parse_tesseract_tsv(&tsv, window_bounds, sx, sy, window_id, start_index)
}

pub fn parse_tesseract_tsv(
    tsv: &str,
    window_bounds: Rect,
    scale_x: f64,
    scale_y: f64,
    window_id: i64,
    start_index: usize,
) -> Vec<ElementRecord> {
    let mut records = Vec::new();
    for (idx, line) in tsv.lines().skip(1).enumerate() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let conf: f64 = cols[10].trim().parse().unwrap_or(-1.0);
        let text = cols[11].trim();
        if conf < 40.0 || text.is_empty() {
            continue;
        }
        let left: f64 = cols[6].trim().parse().unwrap_or(0.0);
        let top: f64 = cols[7].trim().parse().unwrap_or(0.0);
        let w: f64 = cols[8].trim().parse().unwrap_or(0.0);
        let h: f64 = cols[9].trim().parse().unwrap_or(0.0);
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        records.push(ElementRecord {
            index: start_index + records.len(),
            element_id: format!("ocr:{idx}"),
            runtime_id: Vec::new(),
            automation_id: String::new(),
            name: text.to_string(),
            name_digest: crate::model::name_digest(text),
            role: "OcrText".to_string(),
            class_name: String::new(),
            value: None,
            is_enabled: true,
            is_focused: false,
            is_password: false,
            toggle_state: None,
            native_hwnd: 0,
            window_hwnd: window_id,
            bounds: Some(Rect {
                x: window_bounds.x + left * scale_x,
                y: window_bounds.y + top * scale_y,
                width: w * scale_x,
                height: h * scale_y,
            }),
            actions: Vec::new(),
        });
        if records.len() >= 150 {
            break;
        }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tesseract_tsv_into_ocr_elements() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t10\t20\t60\t18\t92.5\tContinue\n\
                   5\t1\t1\t1\t1\t2\t80\t20\t40\t18\t10.0\tnoise\n";
        let bounds = Rect {
            x: 100.0,
            y: 200.0,
            width: 800.0,
            height: 600.0,
        };
        let recs = parse_tesseract_tsv(tsv, bounds, 1.0, 1.0, 42, 10);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].index, 10);
        assert_eq!(recs[0].role, "OcrText");
        assert_eq!(recs[0].name, "Continue");
        assert_eq!(recs[0].bounds.unwrap().x, 110.0);
    }
}
