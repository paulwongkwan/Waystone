use crate::image_enc::encode_png_bytes;
use crate::model::{ElementRecord, Rect};
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TESSERACT_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs native OS OCR (Windows `Windows.Media.Ocr` when available) with `tesseract` CLI fallback
/// over an RGBA8 buffer and returns `OcrText` `ElementRecord`s in screen coordinates.
/// Returns `Vec::new()` gracefully when no OCR engine is available.
pub fn recognize_text_from_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    window_bounds: Rect,
    window_id: i64,
    start_index: usize,
) -> Vec<ElementRecord> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4));
    if width < 8 || height < 8 || expected.is_none_or(|need| rgba.len() < need) {
        return Vec::new();
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(recs) = try_winrt_ocr_rgba(rgba, width, height, window_bounds, window_id, start_index) {
            if !recs.is_empty() {
                return recs;
            }
        }
    }

    let Ok(png) = encode_png_bytes(rgba, width, height) else {
        return Vec::new();
    };
    run_tesseract_tsv(&png, width, height, window_bounds, window_id, start_index)
}

#[cfg(target_os = "windows")]
fn try_winrt_ocr_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    window_bounds: Rect,
    window_id: i64,
    start_index: usize,
) -> Option<Vec<ElementRecord>> {
    use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096);
    if width > max_dim || height > max_dim {
        return None;
    }

    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let byte_len = pixel_count.checked_mul(4)?;
    let mut bgra = Vec::with_capacity(byte_len);
    for px in rgba[..byte_len].as_chunks::<4>().0 {
        bgra.push(px[2]); // B
        bgra.push(px[1]); // G
        bgra.push(px[0]); // R
        bgra.push(255);   // A
    }

    let writer = DataWriter::new().ok()?;
    writer.WriteBytes(&bgra).ok()?;
    let buffer = writer.DetachBuffer().ok()?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Ignore,
    )
    .ok()?;

    let async_op = engine.RecognizeAsync(&bitmap).ok()?;
    let ocr_res = async_op.get().ok()?;
    let lines = ocr_res.Lines().ok()?;

    let sx = if width > 0 {
        window_bounds.width / width as f64
    } else {
        1.0
    };
    let sy = if height > 0 {
        window_bounds.height / height as f64
    } else {
        1.0
    };

    let mut records = Vec::new();
    let line_count = lines.Size().unwrap_or(0);
    for li in 0..line_count {
        let Ok(line) = lines.GetAt(li) else {
            continue;
        };
        let Ok(words) = line.Words() else {
            continue;
        };
        let word_count = words.Size().unwrap_or(0);
        for wi in 0..word_count {
            let Ok(word) = words.GetAt(wi) else {
                continue;
            };
            let raw_text = word.Text().map(|h| h.to_string()).unwrap_or_default();
            let text = raw_text.trim();
            if text.is_empty() {
                continue;
            }
            let Ok(r) = word.BoundingRect() else {
                continue;
            };
            if r.Width <= 0.0 || r.Height <= 0.0 {
                continue;
            }
            let redacted = crate::model::redact_secrets_in_text(text);
            let idx = records.len();
            records.push(ElementRecord {
                index: start_index + idx,
                element_id: format!("ocr:w{li}_{wi}"),
                runtime_id: Vec::new(),
                automation_id: String::new(),
                name: redacted.as_ref().to_string(),
                name_digest: crate::model::name_digest(redacted.as_ref()),
                role: "OcrText".to_string(),
                class_name: String::new(),
                value: None,
                is_enabled: true,
                is_focused: false,
                is_password: false,
                toggle_state: None,
                expand_state: None,
                is_selected: None,
                is_read_only: None,
                is_offscreen: false,
                native_hwnd: 0,
                window_hwnd: window_id,
                bounds: Some(Rect {
                    x: window_bounds.x + (r.X as f64) * sx,
                    y: window_bounds.y + (r.Y as f64) * sy,
                    width: (r.Width as f64) * sx,
                    height: (r.Height as f64) * sy,
                }),
                actions: Vec::new(),
            });
            if records.len() >= 200 {
                return Some(records);
            }
        }
    }
    Some(records)
}

/// Finds the best matching element (AX or `OcrText`) for a requested text phrase, supporting both
/// single-element matches and adjacent multi-word `OcrText` phrase joins on the same visual line.
/// Returns `(matched_label, matched_bounds)`.
pub fn find_text_target_bounds(elements: &[ElementRecord], query: &str) -> Option<(String, Rect)> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let ql = q.to_ascii_lowercase();

    // 1. Exact case-insensitive match on any single element with bounds (prefer OcrText or interactive).
    let mut best_exact: Option<(&ElementRecord, Rect, u8)> = None;
    let mut best_substr: Option<(&ElementRecord, Rect, u8)> = None;
    for el in elements {
        if el.is_password || el.is_offscreen || !el.is_enabled {
            continue;
        }
        let Some(b) = el.bounds.filter(|r| r.is_non_empty()) else {
            continue;
        };
        let name_l = el.name.trim().to_ascii_lowercase();
        let val_l = el
            .value
            .as_deref()
            .map(|v| v.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let prio = if el.role == "OcrText" { 2 } else { 1 };
        if (name_l == ql || (!val_l.is_empty() && val_l == ql))
            && best_exact.is_none_or(|(_, _, p)| prio > p)
        {
            best_exact = Some((el, b, prio));
        } else if (name_l.contains(&ql) || (!val_l.is_empty() && val_l.contains(&ql)))
            && best_substr.is_none_or(|(prev, _, p)| {
                prio > p || (prio == p && el.name.len() < prev.name.len())
            })
        {
            best_substr = Some((el, b, prio));
        }
    }
    if let Some((el, b, _)) = best_exact {
        return Some((el.name.clone(), b));
    }

    // 2. Multi-word phrase search across adjacent same-line OcrText words.
    let q_words: Vec<&str> = ql.split_whitespace().collect();
    if q_words.len() >= 2 {
        let ocr_words: Vec<(&ElementRecord, Rect)> = elements
            .iter()
            .filter(|e| e.role == "OcrText" && !e.name.trim().is_empty())
            .filter_map(|e| e.bounds.filter(|r| r.is_non_empty()).map(|b| (e, b)))
            .collect();
        if ocr_words.len() >= q_words.len() {
            for win_slice in ocr_words.windows(q_words.len()) {
                let words_match = win_slice
                    .iter()
                    .zip(q_words.iter())
                    .all(|((el, _), qw)| el.name.trim().to_ascii_lowercase().contains(qw));
                if !words_match {
                    continue;
                }
                let first_b = win_slice[0].1;
                let same_line = win_slice.iter().all(|(_, b)| {
                    (b.y - first_b.y).abs() <= first_b.height.max(b.height).max(16.0) * 1.2
                });
                if same_line {
                    let min_x = win_slice
                        .iter()
                        .map(|(_, b)| b.x)
                        .fold(f64::INFINITY, f64::min);
                    let min_y = win_slice
                        .iter()
                        .map(|(_, b)| b.y)
                        .fold(f64::INFINITY, f64::min);
                    let max_x = win_slice
                        .iter()
                        .map(|(_, b)| b.x + b.width)
                        .fold(f64::NEG_INFINITY, f64::max);
                    let max_y = win_slice
                        .iter()
                        .map(|(_, b)| b.y + b.height)
                        .fold(f64::NEG_INFINITY, f64::max);
                    let joined = win_slice
                        .iter()
                        .map(|(e, _)| e.name.trim())
                        .collect::<Vec<_>>()
                        .join(" ");
                    return Some((
                        joined,
                        Rect {
                            x: min_x,
                            y: min_y,
                            width: (max_x - min_x).max(1.0),
                            height: (max_y - min_y).max(1.0),
                        },
                    ));
                }
            }
        }
    }

    best_substr.map(|(el, b, _)| (el.name.clone(), b))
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
    cmd.arg(&tmp.0)
        .arg("stdout")
        .arg("--psm")
        .arg("6")
        .arg("tsv")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let stdout_handle = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let deadline = Instant::now() + TESSERACT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let Some(status) = status else {
        return Vec::new();
    };
    let stdout_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        return Vec::new();
    }
    let tsv = String::from_utf8_lossy(&stdout_bytes);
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
        let redacted = crate::model::redact_secrets_in_text(text);
        records.push(ElementRecord {
            index: start_index + records.len(),
            element_id: format!("ocr:{idx}"),
            runtime_id: Vec::new(),
            automation_id: String::new(),
            name: redacted.as_ref().to_string(),
            name_digest: crate::model::name_digest(redacted.as_ref()),
            role: "OcrText".to_string(),
            class_name: String::new(),
            value: None,
            is_enabled: true,
            is_focused: false,
            is_password: false,
            toggle_state: None,
            expand_state: None,
            is_selected: None,
            is_read_only: None,
            is_offscreen: false,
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

    #[test]
    fn ocr_tsv_redacts_secrets() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t10\t20\t200\t18\t95.0\tsk-ws-secret1234567890\n\
                   5\t1\t1\t1\t1\t2\t10\t45\t200\t18\t95.0\thttps://alice:hunter2@example.com\n";
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 300.0,
        };
        let recs = parse_tesseract_tsv(tsv, bounds, 1.0, 1.0, 1, 1);
        assert_eq!(recs.len(), 2);
        assert!(!recs[0].name.contains("secret1234567890"));
        assert!(recs[0].name.contains("[REDACTED]"));
        assert!(!recs[1].name.contains("hunter2"));
        assert!(recs[1].name.contains("[REDACTED]"));
    }

    #[test]
    fn find_text_target_bounds_joins_multi_word_ocr_phrases() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t10\t20\t40\t18\t95.0\tSave\n\
                   5\t1\t1\t1\t1\t2\t55\t21\t50\t18\t95.0\tChanges\n";
        let bounds = Rect {
            x: 100.0,
            y: 200.0,
            width: 800.0,
            height: 600.0,
        };
        let recs = parse_tesseract_tsv(tsv, bounds, 1.0, 1.0, 1, 1);
        let (lbl, rect) = find_text_target_bounds(&recs, "save changes").unwrap();
        assert_eq!(lbl, "Save Changes");
        assert_eq!(rect.x, 110.0);
        assert_eq!(rect.width, 95.0);
    }
}
