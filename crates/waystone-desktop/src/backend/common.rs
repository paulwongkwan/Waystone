use crate::backend::{
    AnnotateParams, AnnotationItem, CaptureScreenParams, ClickParams, DesktopConfig, DragParams,
    FocusWindowParams, GetStateParams, HoverParams, MoveWindowParams, PressKeyParams, QueryParams,
    QueryResult, ScreenCapture, ScrollParams, SecondaryActionParams, SetValueParams,
    TypeTextParams,
};
use crate::image_enc::patch_cell_matches;
use crate::model::{
    ActionReceipt, AppInfo, AppSnapshot, CoordSpace, DesktopError, DisplayLayout, ElementRecord,
    Rect, WindowInfo,
};
use crate::session::SessionStore;

/// Cross-platform desktop automation backend contract.
pub trait DesktopBackend: Send + Sync {
    fn list_displays(&self) -> Result<DisplayLayout, DesktopError>;
    fn list_apps(&self) -> Result<Vec<AppInfo>, DesktopError>;
    fn list_windows(&self, app: &str, display: Option<&str>) -> Result<Vec<WindowInfo>, DesktopError>;
    fn get_app_state(
        &self,
        params: &GetStateParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<AppSnapshot, DesktopError>;
    fn query_elements(
        &self,
        params: &QueryParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<QueryResult, DesktopError>;
    fn click(
        &self,
        params: &ClickParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn secondary_action(
        &self,
        params: &SecondaryActionParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn scroll(
        &self,
        params: &ScrollParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn drag(
        &self,
        params: &DragParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn type_text(
        &self,
        params: &TypeTextParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn press_key(
        &self,
        params: &PressKeyParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn set_value(
        &self,
        params: &SetValueParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn focus_window(
        &self,
        params: &FocusWindowParams,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn capture_screen(&self, params: &CaptureScreenParams) -> Result<ScreenCapture, DesktopError>;
    fn move_window(
        &self,
        params: &MoveWindowParams,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn hover(
        &self,
        params: &HoverParams,
        cfg: &DesktopConfig,
        session: &SessionStore,
    ) -> Result<ActionReceipt, DesktopError>;
    fn annotate_screen(
        &self,
        params: &AnnotateParams,
        session: &SessionStore,
    ) -> Result<String, DesktopError>;
}

/// Filters `elements` according to `QueryParams` while preserving each element's original `rec.index`.
pub fn filter_query_elements(elements: &[ElementRecord], params: &QueryParams) -> Vec<ElementRecord> {
    let text_needle = params
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let role_needle = params
        .role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let auto_needle = params
        .automation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut matches = Vec::new();
    for rec in elements {
        if let Some(rn) = role_needle {
            let role_ok = if params.exact {
                rec.role.eq_ignore_ascii_case(rn)
            } else {
                rec.role.to_ascii_lowercase().contains(&rn.to_ascii_lowercase())
            };
            if !role_ok {
                continue;
            }
        }
        if let Some(an) = auto_needle {
            let auto_ok = if params.exact {
                rec.automation_id.eq_ignore_ascii_case(an)
            } else {
                rec.automation_id
                    .to_ascii_lowercase()
                    .contains(&an.to_ascii_lowercase())
            };
            if !auto_ok {
                continue;
            }
        }
        if let Some(tn) = text_needle {
            let val = rec.value.as_deref().unwrap_or("");
            let text_ok = if params.exact {
                rec.name.eq_ignore_ascii_case(tn) || val.eq_ignore_ascii_case(tn)
            } else {
                let low = tn.to_ascii_lowercase();
                rec.name.to_ascii_lowercase().contains(&low)
                    || val.to_ascii_lowercase().contains(&low)
            };
            if !text_ok {
                continue;
            }
        }
        matches.push(rec.clone());
        if params.limit > 0 && matches.len() >= params.limit {
            break;
        }
    }
    matches
}

/// Matches a Linux window against an `app` query (PID, executable name, `/proc/<pid>/comm`,
/// `WM_CLASS` tokens, or window title). Returns a relevance rank where higher is stronger.
pub fn match_linux_app_query(
    query: &str,
    title: &str,
    class_name: &str,
    exe: &str,
    comm: &str,
    pid: u32,
) -> Option<u8> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return None;
    }
    if pid != 0 && pid.to_string() == q {
        return Some(4);
    }
    let exe_low = exe.trim().to_ascii_lowercase();
    let comm_low = comm.trim().to_ascii_lowercase();
    let exe_stem = std::path::Path::new(&exe_low)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let class_clean = class_name.replace('\0', " ");
    let class_low = class_clean.to_ascii_lowercase();
    let exact_class_tok = class_low.split_whitespace().any(|tok| tok == q);

    if (!exe_low.is_empty() && exe_low == q)
        || (!exe_stem.is_empty() && exe_stem == q)
        || (!comm_low.is_empty() && comm_low == q)
        || exact_class_tok
    {
        return Some(3);
    }
    // Require at least one alphanumeric character for substring matching so
    // punctuation-only queries (e.g. `"-"`, `"/"`) do not spuriously match.
    if !q.chars().any(|c| c.is_alphanumeric()) {
        return None;
    }
    if (!exe_low.is_empty() && exe_low.contains(&q))
        || (!comm_low.is_empty() && comm_low.contains(&q))
        || (!class_low.is_empty() && class_low.contains(&q))
    {
        return Some(2);
    }
    if title.to_ascii_lowercase().contains(&q) {
        return Some(1);
    }
    None
}

/// Builds an actionable error message when no Linux clipboard CLI helper is installed.
pub fn linux_clipboard_missing_message(wayland: bool, x11: bool, tried: &[&str]) -> String {
    let tried_str = if tried.is_empty() {
        "none".to_string()
    } else {
        tried.join(", ")
    };
    let install_hint = match (wayland, x11) {
        (true, true) => "Install `wl-clipboard` (Wayland) or `xclip`/`xsel` (X11).",
        (true, false) => "Install `wl-clipboard` (provides `wl-paste` and `wl-copy`).",
        (false, true) => "Install `xclip` or `xsel` for X11 clipboard access.",
        (false, false) => "Install `wl-clipboard` (Wayland) or `xclip`/`xsel` (X11).",
    };
    format!("No Linux clipboard helper found (tried: {tried_str}). {install_hint}")
}

/// Verifies a TOCTOU patch cell against the cached `SessionStore` 16x16 luma grid.
pub fn verify_patch_against_session(
    session: &SessionStore,
    screenshot_id: Option<&str>,
    window_bounds: Rect,
    screen_x: f64,
    screen_y: f64,
    live_cell_luma: u8,
) -> Result<(), DesktopError> {
    let Some(sid) = screenshot_id else {
        return Ok(());
    };
    let Some(entry) = session.get_screenshot(sid) else {
        return Err(DesktopError::observation_expired(format!(
            "Screenshot `{sid}` expired or was not found; call `get_app_state` again."
        )));
    };
    let Some(meta) = entry.image_meta.as_ref() else {
        return Ok(());
    };
    if meta.patch_grid.len() != 256
        || window_bounds.width <= 0.0
        || window_bounds.height <= 0.0
    {
        return Ok(());
    }
    let norm_x = ((screen_x - window_bounds.x) / window_bounds.width).clamp(0.0, 0.999);
    let norm_y = ((screen_y - window_bounds.y) / window_bounds.height).clamp(0.0, 0.999);
    if !patch_cell_matches(&meta.patch_grid, norm_x, norm_y, live_cell_luma, 28) {
        return Err(DesktopError::stale(
            "Target visual patch changed since the referenced screenshot; call `get_app_state` again.",
        ));
    }
    Ok(())
}

/// Resolves an `AnnotationItem`'s screen-space `(x, y, width, height)` using either a cached element
/// or explicit coordinates in `CoordSpace`.
pub fn resolve_annotation_bounds(
    item: &AnnotationItem,
    window_bounds: Rect,
    session: &SessionStore,
) -> Result<Rect, DesktopError> {
    if let (Some(app), Some(idx)) = (item.app.as_deref(), item.element_index) {
        if let Some(el) = session.find_element(app, item.window_id, idx, item.element_id.as_deref())
        {
            if let Some(b) = el.bounds {
                return Ok(b);
            }
        }
    }
    let raw_x = item.x.unwrap_or(0.0);
    let raw_y = item.y.unwrap_or(0.0);
    let raw_w = item.width.unwrap_or(40.0).max(1.0);
    let raw_h = item.height.unwrap_or(24.0).max(1.0);
    let (sx, sy, w, h) = match item.coord_space {
        CoordSpace::Screen => (raw_x, raw_y, raw_w, raw_h),
        CoordSpace::Window => (window_bounds.x + raw_x, window_bounds.y + raw_y, raw_w, raw_h),
        CoordSpace::Normalized => (
            window_bounds.x + (raw_x / 1000.0) * window_bounds.width,
            window_bounds.y + (raw_y / 1000.0) * window_bounds.height,
            (raw_w / 1000.0) * window_bounds.width,
            (raw_h / 1000.0) * window_bounds.height,
        ),
        CoordSpace::Screenshot => {
            if let Some(sid) = item.screenshot_id.as_deref() {
                if let Some(ss) = session.get_screenshot(sid) {
                    if let Some(meta) = ss.image_meta.as_ref() {
                        let scx = meta.scale_x.max(0.01);
                        let scy = meta.scale_y.max(0.01);
                        (
                            window_bounds.x + meta.offset_x + raw_x * scx,
                            window_bounds.y + meta.offset_y + raw_y * scy,
                            raw_w * scx,
                            raw_h * scy,
                        )
                    } else {
                        (window_bounds.x + raw_x, window_bounds.y + raw_y, raw_w, raw_h)
                    }
                } else {
                    (window_bounds.x + raw_x, window_bounds.y + raw_y, raw_w, raw_h)
                }
            } else {
                (window_bounds.x + raw_x, window_bounds.y + raw_y, raw_w, raw_h)
            }
        }
    };
    Ok(Rect {
        x: sx,
        y: sy,
        width: w.max(1.0),
        height: h.max(1.0),
    })
}

/// Splits `text` into UTF-16 code-unit chunks of at most `max_units` (minimum 2) without ever
/// splitting a UTF-16 surrogate pair across chunk boundaries.
pub fn chunk_utf16_no_surrogate_split(text: &str, max_units: usize) -> Vec<Vec<u16>> {
    let limit = max_units.max(2);
    let mut chunks = Vec::new();
    let mut cur = Vec::with_capacity(limit);
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        let units = ch.encode_utf16(&mut buf);
        if !cur.is_empty() && cur.len() + units.len() > limit {
            chunks.push(std::mem::take(&mut cur));
        }
        cur.extend_from_slice(units);
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rec(index: usize, role: &str, name: &str) -> ElementRecord {
        ElementRecord {
            index,
            element_id: format!("id-{index}"),
            runtime_id: vec![index as i32],
            automation_id: format!("auto-{index}"),
            name: name.into(),
            name_digest: String::new(),
            role: role.into(),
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
            window_hwnd: 1,
            bounds: Some(Rect {
                x: 10.0,
                y: 20.0,
                width: 80.0,
                height: 24.0,
            }),
            actions: vec!["invoke".into()],
        }
    }

    #[test]
    fn filter_query_elements_preserves_original_indices() {
        let elements = vec![
            sample_rec(0, "Text", "Header"),
            sample_rec(1, "Button", "Save Draft"),
            sample_rec(2, "Button", "Submit"),
        ];
        let params = QueryParams {
            app: "MockApp".into(),
            window_id: None,
            text: Some("Submit".into()),
            role: Some("Button".into()),
            automation_id: None,
            exact: true,
            limit: 10,
        };
        let found = filter_query_elements(&elements, &params);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].index, 2);
        assert_eq!(found[0].element_id, "id-2");
    }

    #[test]
    fn match_linux_app_query_matches_exe_comm_class_pid_and_ranks() {
        let title = "Upload Section - Dreamstime - Chromium";
        let class_name = "chromium\0Chromium";
        let exe = "chrome";
        let comm = "chrome";
        assert_eq!(
            match_linux_app_query("4242", title, class_name, exe, comm, 4242),
            Some(4)
        );
        assert_eq!(
            match_linux_app_query("chrome", title, class_name, exe, comm, 4242),
            Some(3)
        );
        assert_eq!(
            match_linux_app_query("chromium", title, class_name, exe, comm, 4242),
            Some(3)
        );
        assert_eq!(
            match_linux_app_query("chrom", title, class_name, exe, comm, 4242),
            Some(2)
        );
        assert_eq!(
            match_linux_app_query("dreamstime", title, class_name, exe, comm, 4242),
            Some(1)
        );
        assert_eq!(
            match_linux_app_query("firefox", title, class_name, exe, comm, 4242),
            None
        );
        assert_eq!(
            match_linux_app_query("", title, class_name, exe, comm, 4242),
            None
        );
    }

    #[test]
    fn linux_clipboard_missing_message_names_helpers_and_install_hints() {
        let x11_msg = linux_clipboard_missing_message(false, true, &["xclip", "xsel"]);
        assert!(x11_msg.contains("xclip"));
        assert!(x11_msg.contains("xsel"));
        let wl_msg = linux_clipboard_missing_message(true, false, &["wl-paste"]);
        assert!(wl_msg.contains("wl-clipboard"));
    }

    #[test]
    fn resolve_annotation_bounds_scales_normalized_and_screenshot_spaces() {
        let store = SessionStore::new();
        let wb = Rect {
            x: 100.0,
            y: 50.0,
            width: 1000.0,
            height: 500.0,
        };
        let norm_item = AnnotationItem {
            app: None,
            window_id: None,
            element_index: None,
            element_id: None,
            shape: crate::overlay_render::AnnotationShape::Box,
            label: None,
            color: None,
            step: None,
            x: Some(500.0),
            y: Some(200.0),
            width: Some(100.0),
            height: Some(200.0),
            to_x: None,
            to_y: None,
            coord_space: CoordSpace::Normalized,
            screenshot_id: None,
        };
        let nr = resolve_annotation_bounds(&norm_item, wb, &store).unwrap();
        assert!((nr.x - 600.0).abs() < 1e-6);
        assert!((nr.y - 150.0).abs() < 1e-6);
        assert!((nr.width - 100.0).abs() < 1e-6);
        assert!((nr.height - 100.0).abs() < 1e-6);

        store.put(crate::session::CachedAppState {
            app_key: "app".into(),
            app_name: "app".into(),
            pid: 1,
            window_id: 1,
            window_bounds: wb,
            image_meta: Some(std::sync::Arc::new(crate::model::ImageMeta {
                width: 500,
                height: 250,
                scale_x: 2.0,
                scale_y: 2.0,
                offset_x: 10.0,
                offset_y: 20.0,
                raw_bytes: 100,
                budget_scaled: false,
                max_image_bytes: 110_000,
                screenshot_id: "ss-scale".into(),
                is_region: false,
                mime_type: "image/jpeg".into(),
                image_hash: String::new(),
                changed_regions: vec![],
                changed_ratio: None,
                patch_grid: vec![],
            })),
            elements: std::sync::Arc::new(vec![]),
            tree_hash: 0,
            ax_valid: true,
            updated_at: std::time::Instant::now(),
            process_start_time: None,
            last_unverified_action_sig: None,
        });
        let ss_item = AnnotationItem {
            x: Some(50.0),
            y: Some(25.0),
            width: Some(40.0),
            height: Some(30.0),
            coord_space: CoordSpace::Screenshot,
            screenshot_id: Some("ss-scale".into()),
            ..norm_item
        };
        let sr = resolve_annotation_bounds(&ss_item, wb, &store).unwrap();
        assert!((sr.x - 210.0).abs() < 1e-6);
        assert!((sr.y - 120.0).abs() < 1e-6);
        assert!((sr.width - 80.0).abs() < 1e-6);
        assert!((sr.height - 60.0).abs() < 1e-6);
    }

    #[test]
    fn chunk_utf16_never_splits_surrogate_pairs() {
        // 19 ASCII units + 1 emoji (2 UTF-16 units) = 21 units total
        let s = format!("{}🚀end", "a".repeat(19));
        let chunks = chunk_utf16_no_surrogate_split(&s, 20);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 19);
        assert_eq!(chunks[1].len(), 5);
        for c in &chunks {
            assert!(String::from_utf16(c).is_ok(), "surrogate pair was split!");
        }
        let rejoined: String = chunks
            .iter()
            .map(|c| String::from_utf16(c).unwrap())
            .collect();
        assert_eq!(rejoined, s);
    }
}
