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
    let w = item.width.unwrap_or(40.0).max(1.0);
    let h = item.height.unwrap_or(24.0).max(1.0);
    let (sx, sy) = match item.coord_space {
        CoordSpace::Screen => (raw_x, raw_y),
        CoordSpace::Window => (window_bounds.x + raw_x, window_bounds.y + raw_y),
        CoordSpace::Normalized => (
            window_bounds.x + raw_x * window_bounds.width,
            window_bounds.y + raw_y * window_bounds.height,
        ),
        CoordSpace::Screenshot => {
            if let Some(sid) = item.screenshot_id.as_deref() {
                if let Some(ss) = session.get_screenshot(sid) {
                    if let Some(meta) = ss.image_meta.as_ref() {
                        (
                            window_bounds.x + meta.offset_x + raw_x * meta.scale_x,
                            window_bounds.y + meta.offset_y + raw_y * meta.scale_y,
                        )
                    } else {
                        (window_bounds.x + raw_x, window_bounds.y + raw_y)
                    }
                } else {
                    (window_bounds.x + raw_x, window_bounds.y + raw_y)
                }
            } else {
                (window_bounds.x + raw_x, window_bounds.y + raw_y)
            }
        }
    };
    Ok(Rect {
        x: sx,
        y: sy,
        width: w,
        height: h,
    })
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
}
