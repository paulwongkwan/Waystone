use super::*;
pub(super) fn lookup_cached_element(
    cached: &CachedAppState,
    app: &str,
    element_index: Option<usize>,
    element_id: Option<&str>,
) -> Result<ElementRecord, DesktopError> {
    let target_label = if !app.trim().is_empty() {
        app.trim().to_string()
    } else if !cached.app_name.is_empty() {
        cached.app_name.clone()
    } else {
        format!("window [{}]", cached.window_id)
    };
    if !cached.ax_valid {
        return Err(DesktopError::stale(format!(
            "Element handles for `{target_label}` were invalidated; call `get_app_state` with include_ax=true."
        )));
    }
    let rec = if let Some(eid) = element_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = cached.elements.iter().find(|e| e.element_id == eid).cloned() {
            found
        } else if let Some(idx) = element_index.filter(|&i| i >= 1) {
            let max_idx = cached.elements.iter().map(|e| e.index).max().unwrap_or(0);
            if max_idx > 0 && idx > max_idx {
                return Err(DesktopError::invalid_index(format!(
                    "Element index {idx} is out of range (valid: 1..={max_idx}) for `{target_label}`; call `get_app_state` with include_ax=true."
                )));
            }
            cached
                .elements
                .iter()
                .find(|e| e.index == idx)
                .cloned()
                .ok_or_else(|| {
                    DesktopError::stale(format!(
                        "Element index {idx} not found in latest observation for `{target_label}`; call `get_app_state` with include_ax=true."
                    ))
                })?
        } else {
            return Err(DesktopError::stale(format!(
                "Element id `{eid}` not found in latest observation for `{target_label}`; call `get_app_state` with include_ax=true or `query_elements`."
            )));
        }
    } else if let Some(idx) = element_index {
        let max_idx = cached.elements.iter().map(|e| e.index).max().unwrap_or(0);
        if idx == 0 || (max_idx > 0 && idx > max_idx) {
            return Err(DesktopError::invalid_index(format!(
                "Element index {idx} is out of range (valid: 1..={max_idx}) for `{target_label}`; call `get_app_state` with include_ax=true."
            )));
        }
        cached
            .elements
            .iter()
            .find(|e| e.index == idx)
            .cloned()
            .ok_or_else(|| {
                DesktopError::stale(format!(
                    "Element index {idx} not found in latest observation for `{target_label}`; call `get_app_state` with include_ax=true."
                ))
            })?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide either `element_id` or `element_index`",
        ));
    };
    if !rec.is_enabled {
        return Err(DesktopError::disabled(format!(
            "Element [{}] ({}) is disabled",
            rec.index, rec.role
        )));
    }
    Ok(rec)
}

pub(super) fn require_cached_element(
    session: &SessionStore,
    app: &str,
    window_id: Option<i64>,
    element_index: Option<usize>,
    element_id: Option<&str>,
) -> Result<(CachedAppState, ElementRecord), DesktopError> {
    let win = resolve_target_window(app, window_id)?;
    let wid = hwnd_to_i64(win.hwnd);
    let target_label = if !app.trim().is_empty() {
        app.trim().to_string()
    } else if !win.exe_stem.is_empty() {
        win.exe_stem.clone()
    } else {
        format!("window [{wid}]")
    };
    let cached = session.get_by_window_id(wid).ok_or_else(|| {
        DesktopError::observation_expired(format!(
            "No active observation for `{target_label}` window [{wid}] (observations expire after 10 minutes); call `get_app_state` with include_ax=true or `query_elements` first."
        ))
    })?;
    if let (Some(expected_st), Some(live_st)) = (cached.process_start_time, win.process_start_time) {
        if expected_st != live_st {
            return Err(DesktopError::stale(format!(
                "Target process PID {} restarted since last observation; call `get_app_state` again.",
                win.pid
            )));
        }
    }
    let rec = lookup_cached_element(&cached, &target_label, element_index, element_id)?;
    Ok((cached, rec))
}

pub(super) fn is_pid_or_hwnd_foreground(hwnd: HWND, pid: u32) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return false;
    }
    if fg == hwnd {
        return true;
    }
    if pid != 0 {
        let mut fg_pid = 0u32;
        unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
        return fg_pid == pid;
    }
    false
}

pub(super) fn activate_window(hwnd: HWND) -> Result<bool, DesktopError> {
    if !unsafe { IsWindow(hwnd) }.as_bool() {
        return Err(DesktopError::stale("Target window no longer exists."));
    }
    if unsafe { IsIconic(hwnd) }.as_bool() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
    }

    let mut msg = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }

    let mut target_pid = 0u32;
    let target_tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut target_pid)) };
    let fg = unsafe { GetForegroundWindow() };
    let fg_tid = if !fg.0.is_null() {
        unsafe { GetWindowThreadProcessId(fg, None) }
    } else {
        0
    };
    let cur_tid = unsafe { GetCurrentThreadId() };

    let attach_fg = fg_tid != 0 && fg_tid != cur_tid;
    let attach_target = target_tid != 0 && target_tid != cur_tid && target_tid != fg_tid;

    unsafe {
        if attach_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, true);
        }
        if attach_target {
            let _ = AttachThreadInput(cur_tid, target_tid, true);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attach_target {
            let _ = AttachThreadInput(cur_tid, target_tid, false);
        }
        if attach_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }

    let deadline = Instant::now() + Duration::from_millis(120);
    loop {
        if is_pid_or_hwnd_foreground(hwnd, target_pid) {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    unsafe {
        SwitchToThisWindow(hwnd, true);
        let _ = SetForegroundWindow(hwnd);
    }
    let deadline2 = Instant::now() + Duration::from_millis(100);
    loop {
        if is_pid_or_hwnd_foreground(hwnd, target_pid) {
            return Ok(true);
        }
        if Instant::now() >= deadline2 {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn ensure_foreground_with_retry(hwnd: HWND, pid: u32) -> Result<bool, DesktopError> {
    if is_pid_or_hwnd_foreground(hwnd, pid) {
        return Ok(true);
    }
    for attempt in 0..3 {
        if attempt > 0 {
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                let _ = SetWindowPos(
                    hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            }
        }
        if activate_window(hwnd)? {
            return Ok(true);
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    Ok(is_pid_or_hwnd_foreground(hwnd, pid))
}

pub fn focus_window(
    params: &FocusWindowParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    let win = resolve_target_window(&params.app, params.window_id)?;
    assert_input_allowed_for_pid(win.pid)?;
    assert_window_responds(win.hwnd, &params.app)?;
    let verified = activate_window(win.hwnd)?;
    Ok(ActionReceipt {
        delivery: if verified {
            DeliveryStatus::DeliveredVerified
        } else {
            DeliveryStatus::DeliveredUnverified
        },
        via: "set_foreground".into(),
        message: if verified {
            format!("Focused window `{}` (PID {}).", win.title, win.pid)
        } else {
            format!(
                "Attempted to focus window `{}` (PID {}), but Windows kept another window in foreground.",
                win.title, win.pid
            )
        },
        window_id: hwnd_to_i64(win.hwnd),
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub(super) fn post_client_click(
    hwnd: HWND,
    screen_x: i32,
    screen_y: i32,
    button: &str,
    count: u32,
) -> Result<(), DesktopError> {
    let mut root_pt = POINT {
        x: screen_x,
        y: screen_y,
    };
    if !unsafe { ScreenToClient(hwnd, &mut root_pt) }.as_bool() {
        return Err(DesktopError::action_failed("ScreenToClient failed"));
    }
    let child = unsafe { ChildWindowFromPointEx(hwnd, root_pt, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED) };
    let target_hwnd = if !child.0.is_null() && child != hwnd {
        child
    } else {
        hwnd
    };
    let mut pt = POINT {
        x: screen_x,
        y: screen_y,
    };
    if !unsafe { ScreenToClient(target_hwnd, &mut pt) }.as_bool() {
        pt = root_pt;
    }
    let lparam = LPARAM(((pt.y & 0xFFFF) << 16 | (pt.x & 0xFFFF)) as isize);
    let (down_msg, up_msg, dbl_msg) = match button {
        "left" => (WM_LBUTTONDOWN, WM_LBUTTONUP, Some(WM_LBUTTONDBLCLK)),
        "right" => (WM_RBUTTONDOWN, WM_RBUTTONUP, None),
        "middle" => (WM_MBUTTONDOWN, WM_MBUTTONUP, None),
        other => {
            return Err(DesktopError::invalid_args(format!(
                "`mouse_button` must be `left`, `right`, or `middle` (got `{other}`)"
            )));
        }
    };
    let wparam_down = match button {
        "left" => WPARAM(1),
        "right" => WPARAM(2),
        "middle" => WPARAM(16),
        _ => WPARAM(1),
    };
    unsafe {
        let _ = PostMessageW(target_hwnd, WM_MOUSEMOVE, WPARAM(0), lparam);
        for i in 0..count.max(1) {
            if i == 1 {
                if let Some(dbl) = dbl_msg {
                    let _ = PostMessageW(target_hwnd, dbl, wparam_down, lparam);
                    let _ = PostMessageW(target_hwnd, up_msg, WPARAM(0), lparam);
                    continue;
                }
            }
            let _ = PostMessageW(target_hwnd, down_msg, wparam_down, lparam);
            let _ = PostMessageW(target_hwnd, up_msg, WPARAM(0), lparam);
        }
    }
    Ok(())
}

pub(super) fn verify_global_point(hwnd: HWND, expected_bounds: Rect, sx: i32, sy: i32) -> Result<(), DesktopError> {
    let cur = get_hwnd_rect(hwnd).ok_or_else(|| {
        DesktopError::stale("Window disappeared before global input; observe again.")
    })?;
    if (cur.x - expected_bounds.x).abs() > 6.0
        || (cur.y - expected_bounds.y).abs() > 6.0
        || (cur.width - expected_bounds.width).abs() > 12.0
        || (cur.height - expected_bounds.height).abs() > 12.0
    {
        return Err(DesktopError::stale(
            "Window geometry changed since last observation; call `get_app_state` again.",
        ));
    }

    let sxf = sx as f64;
    let syf = sy as f64;
    if sxf < cur.x || syf < cur.y || sxf >= cur.x + cur.width || syf >= cur.y + cur.height {
        return Err(DesktopError::invalid_args(format!(
            "Target point ({sx}, {sy}) is outside window bounds (x:{:.0}, y:{:.0}, w:{:.0}, h:{:.0})",
            cur.x, cur.y, cur.width, cur.height
        )));
    }

    let mon = unsafe { MonitorFromPoint(POINT { x: sx, y: sy }, MONITOR_DEFAULTTONULL) };
    if mon.0.is_null() {
        return Err(DesktopError::invalid_args(format!(
            "Target point ({sx}, {sy}) is not on any active display monitor"
        )));
    }

    let mut target_pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut target_pid)) };
    let hit = unsafe { WindowFromPoint(POINT { x: sx, y: sy }) };
    if hit.0.is_null() {
        return Err(DesktopError::action_failed(
            "Target coordinate is outside any visible window",
        ));
    }
    let mut hit_pid = 0u32;
    unsafe { GetWindowThreadProcessId(hit, Some(&mut hit_pid)) };
    if hit != hwnd && hit_pid != target_pid {
        return Err(DesktopError::action_failed(
            "Target point is occluded by another application's window; bring target window into view first.",
        ));
    }
    Ok(())
}

pub(super) fn check_sensitive_hwnd(
    hwnd: HWND,
    app_or_exe: &str,
    cfg: &DesktopConfig,
) -> Result<(), DesktopError> {
    let title = get_window_text_str(hwnd);
    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(app_or_exe, &title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Input blocked for sensitive credential/security application.",
        ));
    }
    safety::check_app_scope(app_or_exe, &title, &cfg.allowed_apps)?;
    Ok(())
}

fn resolve_ocr_text_target(
    app: &str,
    window_id: Option<i64>,
    ocr_text: &str,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<(RawWindow, String, Rect), DesktopError> {
    let win = resolve_target_window(app, window_id)?;
    let wid = hwnd_to_i64(win.hwnd);
    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(&win.exe_stem, &win.title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Input blocked for sensitive credential/security application.",
        ));
    }
    safety::check_app_scope(&win.exe_stem, &win.title, &cfg.allowed_apps)?;
    assert_window_responds(win.hwnd, app)?;

    if let Some(cached) = session.get_by_window_id(wid) {
        if let Some((lbl, rect)) = crate::ocr::find_text_target_bounds(&cached.elements, ocr_text) {
            return Ok((win, lbl, rect));
        }
    }
    if win.is_minimized {
        return Err(DesktopError::state_unavailable(
            "Target window is minimized; cannot run OCR text lookup.",
        ));
    }
    let (mut bgra, cap_w, cap_h, cap_ox, cap_oy) =
        capture_window_raw_bgra(win.hwnd, win.bounds, false, &[])
            .map_err(DesktopError::state_unavailable)?;
    crate::image_enc::bgra_to_rgba_in_place(&mut bgra);
    let ocr_bounds = Rect {
        x: win.bounds.x + cap_ox,
        y: win.bounds.y + cap_oy,
        width: cap_w as f64,
        height: cap_h as f64,
    };
    let recs = crate::ocr::recognize_text_from_rgba(&bgra, cap_w, cap_h, ocr_bounds, wid, 1);
    let (lbl, rect) = crate::ocr::find_text_target_bounds(&recs, ocr_text).ok_or_else(|| {
        DesktopError::stale(format!(
            "No visible OCR text matching `{ocr_text}` found in `{}`.",
            win.title
        ))
    })?;
    Ok((win, lbl, rect))
}

pub(super) fn compute_range_step(
    cur: f64,
    small_change: f64,
    min: Option<f64>,
    max: Option<f64>,
    increment: bool,
) -> f64 {
    let step = if small_change.is_finite() && small_change > 0.0 {
        small_change
    } else {
        1.0
    };
    let mut next = if increment { cur + step } else { cur - step };
    if let Some(lo) = min.filter(|v| v.is_finite()) {
        next = next.max(lo);
    }
    if let Some(hi) = max.filter(|v| v.is_finite()) {
        next = next.min(hi);
    }
    next
}

pub(super) fn map_virtual_screen_point(sx: i32, sy: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> (i32, i32) {
    let ax = (((sx as f64 - vx as f64) + 0.5) * 65536.0 / (vw.max(1) as f64))
        .floor()
        .clamp(0.0, 65535.0) as i32;
    let ay = (((sy as f64 - vy as f64) + 0.5) * 65536.0 / (vh.max(1) as f64))
        .floor()
        .clamp(0.0, 65535.0) as i32;
    (ax, ay)
}

pub(super) fn screen_to_virtual_abs(sx: i32, sy: i32) -> (i32, i32) {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
    map_virtual_screen_point(sx, sy, vx, vy, vw, vh)
}

pub(super) fn modifier_vk(m: Modifier) -> VIRTUAL_KEY {
    match m {
        Modifier::Ctrl => VK_LCONTROL,
        Modifier::Alt => VK_LMENU,
        Modifier::Shift => VK_LSHIFT,
        Modifier::Super => VK_LWIN,
    }
}

pub(super) fn modifier_family_matches(held: &[VIRTUAL_KEY], candidate: VIRTUAL_KEY) -> bool {
    let family = |vk: VIRTUAL_KEY| -> Option<u8> {
        if vk == VK_CONTROL || vk == VK_LCONTROL || vk == VK_RCONTROL {
            Some(1)
        } else if vk == VK_MENU || vk == VK_LMENU || vk == VK_RMENU {
            Some(2)
        } else if vk == VK_SHIFT || vk == VK_LSHIFT || vk == VK_RSHIFT {
            Some(3)
        } else if vk == VK_LWIN || vk == VK_RWIN {
            Some(4)
        } else {
            None
        }
    };
    let cand_fam = family(candidate);
    held.iter().any(|&h| {
        h == candidate || (cand_fam.is_some() && family(h) == cand_fam)
    })
}

/// Checks physical modifier keys (explicitly excluding `VK_GAMEPAD_*` 0xC3..=0xDA)
/// so global SendInput never collides with a modifier key the user is holding.
pub(super) fn ensure_no_user_modifiers_held(agent_held: &[VIRTUAL_KEY]) -> Result<(), DesktopError> {
    const CHECK_MODS: [VIRTUAL_KEY; 12] = [
        VK_CONTROL,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_MENU,
        VK_LMENU,
        VK_RMENU,
        VK_SHIFT,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LWIN,
        VK_RWIN,
        VIRTUAL_KEY(0x5D), // VK_APPS
    ];
    let deadline = Instant::now() + Duration::from_millis(150);
    loop {
        let held_user = CHECK_MODS.iter().any(|&vk| {
            if modifier_family_matches(agent_held, vk) {
                return false;
            }
            unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
        });
        if !held_user {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(DesktopError::action_failed(
                "User is physically holding a modifier key (Ctrl/Alt/Shift/Win); refusing global SendInput to prevent unintended shortcuts.",
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn align_cursor_before_click(sx: i32, sy: i32) -> Result<(), DesktopError> {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return Ok(());
    }
    let dx = (pt.x as i64 - sx as i64).abs();
    let dy = (pt.y as i64 - sy as i64).abs();
    if dx <= 2 && dy <= 2 {
        return Ok(());
    }
    if dx > 12 || dy > 12 {
        return Err(DesktopError::action_failed(format!(
            "Pointer moved off target before click (expected ({sx},{sy}), observed ({},{})); user may have taken over.",
            pt.x, pt.y
        )));
    }
    let (ax, ay) = screen_to_virtual_abs(sx, sy);
    let inp = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: ax,
                dy: ay,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: EVENT_TAG,
            },
        },
    }];
    unsafe {
        let _ = SendInput(&inp, std::mem::size_of::<INPUT>() as i32);
    }
    Ok(())
}

pub(super) fn resolve_uia_hit_element(uia: &IUIAutomation, sx: i32, sy: i32, root_hwnd: HWND) -> Option<(String, String)> {
    let pt_hwnd = unsafe { WindowFromPoint(POINT { x: sx, y: sy }) };
    if pt_hwnd.0.is_null() {
        return None;
    }
    let pt_root = unsafe { GetAncestor(pt_hwnd, GA_ROOT) };
    if pt_root != root_hwnd && pt_hwnd != root_hwnd {
        return None;
    }
    let walker = unsafe { uia.ControlViewWalker() }.ok()?;
    let mut el = unsafe { uia.ElementFromPoint(POINT { x: sx, y: sy }) }.ok()?;
    for _ in 0..4 {
        let ctrl = unsafe { el.CurrentControlType() }.map(|c| control_type_name(c.0)).unwrap_or("");
        if ctrl != "Text" && ctrl != "Image" {
            let name = unsafe { el.CurrentName() }.map(|b| b.to_string()).unwrap_or_default();
            return Some((ctrl.to_string(), name));
        }
        el = unsafe { walker.GetParentElement(&el) }.ok()?;
    }
    None
}

pub(super) fn send_global_click(
    sx: i32,
    sy: i32,
    button: &str,
    count: u32,
    agent_held: &[VIRTUAL_KEY],
) -> Result<(), DesktopError> {
    ensure_no_user_modifiers_held(agent_held)?;
    let (ax, ay) = screen_to_virtual_abs(sx, sy);
    let (down_flag, up_flag) = match button {
        "left" => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        other => {
            return Err(DesktopError::invalid_args(format!(
                "`mouse_button` must be `left`, `right`, or `middle` (got `{other}`)"
            )));
        }
    };

    let move_inp = [INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: ax,
                dy: ay,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: EVENT_TAG,
            },
        },
    }];
    if unsafe { SendInput(&move_inp, std::mem::size_of::<INPUT>() as i32) } == 0 {
        return Err(DesktopError::action_failed("SendInput mouse move failed"));
    }
    align_cursor_before_click(sx, sy)?;

    let mut inputs = Vec::with_capacity((count.max(1) as usize) * 2);
    for _ in 0..count.max(1) {
        inputs.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: down_flag,
                    time: 0,
                    dwExtraInfo: EVENT_TAG,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: 0,
                    dwFlags: up_flag,
                    time: 0,
                    dwExtraInfo: EVENT_TAG,
                },
            },
        });
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent == 0 {
        return Err(DesktopError::action_failed("SendInput mouse click failed"));
    }
    Ok(())
}

pub(super) fn is_non_clickable_role(role: &str) -> bool {
    matches!(
        role.to_ascii_lowercase().as_str(),
        "window"
            | "text"
            | "pane"
            | "group"
            | "document"
            | "list"
            | "table"
            | "tree"
            | "scrollbar"
            | "titlebar"
            | "statusbar"
            | "separator"
            | "tooltip"
            | "progressbar"
    )
}

pub(super) fn has_clickable_action(actions: &[String]) -> bool {
    actions.iter().any(|a| {
        matches!(
            a.as_str(),
            "invoke" | "toggle" | "select" | "expand_collapse" | "legacy_action"
        )
    })
}

pub(super) fn click_verb(button: &str, count: u32) -> String {
    let base = match button {
        "right" => "Right-clicked",
        "middle" => "Middle-clicked",
        _ => "Clicked",
    };
    if count > 1 {
        format!("{base} ({count}x)")
    } else {
        base.to_string()
    }
}

pub(super) fn find_expanded_combobox_for_listitem(
    uia: &IUIAutomation,
    req: &IUIAutomationCacheRequest,
    el: &IUIAutomationElement,
    cached: &CachedAppState,
) -> Option<IUIAutomationElement> {
    if let Ok(walker) = unsafe { uia.ControlViewWalker() } {
        let mut cur = el.clone();
        for _ in 0..5 {
            let Ok(parent) = (unsafe { walker.GetParentElement(&cur) }) else {
                break;
            };
            let ctrl = unsafe { parent.CurrentControlType() }
                .map(|c| control_type_name(c.0))
                .unwrap_or("");
            if ctrl == "ComboBox" {
                if let Ok(ec) = unsafe {
                    parent.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                        UIA_ExpandCollapsePatternId,
                    )
                } {
                    if unsafe { ec.CurrentExpandCollapseState() }.ok()
                        == Some(ExpandCollapseState_Expanded)
                    {
                        return Some(parent);
                    }
                }
            }
            cur = parent;
        }
    }

    for cb_rec in cached
        .elements
        .iter()
        .filter(|e| e.role == "ComboBox" && e.actions.iter().any(|a| a == "expand_collapse"))
    {
        if let Ok(cb_el) = find_live_element(uia, req, cb_rec) {
            if let Ok(ec) = unsafe {
                cb_el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                    UIA_ExpandCollapsePatternId,
                )
            } {
                if unsafe { ec.CurrentExpandCollapseState() }.ok()
                    == Some(ExpandCollapseState_Expanded)
                {
                    return Some(cb_el);
                }
            }
        }
    }
    None
}

pub(super) fn try_collapse_parent_combobox(
    combo_opt: Option<IUIAutomationElement>,
    rec: &ElementRecord,
    via_label: &str,
    via_code: &str,
    window_id: i64,
    pre_hash: Option<u64>,
) -> Option<ActionReceipt> {
    let combo = combo_opt?;
    let ec = unsafe {
        combo.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
    }
    .ok()?;
    if unsafe { ec.CurrentExpandCollapseState() }.ok() == Some(ExpandCollapseState_Expanded) {
        let _ = unsafe { ec.Collapse() };
        std::thread::sleep(Duration::from_millis(50));
    }
    let collapsed = unsafe { ec.CurrentExpandCollapseState() }.ok() == Some(ExpandCollapseState_Collapsed);
    Some(ActionReceipt {
        delivery: if collapsed {
            DeliveryStatus::DeliveredVerified
        } else {
            DeliveryStatus::DeliveredUnverified
        },
        via: via_code.into(),
        message: if collapsed {
            format!(
                "Selected [{}] {} via {} and collapsed parent ComboBox.",
                rec.index, rec.role, via_label
            )
        } else {
            format!(
                "Selected [{}] {} via {}, but parent ComboBox popup remained expanded; call `perform_secondary_action` collapse on the ComboBox.",
                rec.index, rec.role, via_label
            )
        },
        window_id,
        pre_action_tree_hash: pre_hash,
        allow_hash_verification: collapsed,
        settle_after_action: false,
    })
}

pub(super) fn resolve_fresh_coord_context(
    win: &RawWindow,
    coord_space: crate::model::CoordSpace,
    session: &SessionStore,
) -> Result<(Rect, Option<Arc<ImageMeta>>), DesktopError> {
    let wid = hwnd_to_i64(win.hwnd);
    let fresh_bounds = get_hwnd_rect(win.hwnd).unwrap_or(win.bounds);
    let cached = session.get_by_window_id(wid);
    let img_meta = match cached {
        Some(ref c) => {
            let size_changed = (c.window_bounds.width - fresh_bounds.width).abs() > 2.0
                || (c.window_bounds.height - fresh_bounds.height).abs() > 2.0;
            let pos_changed = (c.window_bounds.x - fresh_bounds.x).abs() > 2.0
                || (c.window_bounds.y - fresh_bounds.y).abs() > 2.0;
            if coord_space == crate::model::CoordSpace::Screenshot && size_changed {
                return Err(DesktopError::stale(
                    "Window size changed since last screenshot; call `get_app_state` with `include_screenshot=true` again.",
                ));
            }
            if pos_changed || size_changed {
                session.update_window_bounds(wid, fresh_bounds);
            }
            if size_changed {
                None
            } else {
                c.image_meta.clone()
            }
        }
        None => None,
    };
    Ok((fresh_bounds, img_meta))
}

pub(super) fn compensate_dwm_frame_rect(
    tx: i32,
    ty: i32,
    tw: i32,
    th: i32,
    outer: Rect,
    visible: Rect,
) -> (i32, i32, i32, i32) {
    let inset_left = (visible.x - outer.x).round().clamp(0.0, 48.0) as i32;
    let inset_top = (visible.y - outer.y).round().clamp(0.0, 48.0) as i32;
    let inset_right = ((outer.x + outer.width) - (visible.x + visible.width))
        .round()
        .clamp(0.0, 48.0) as i32;
    let inset_bottom = ((outer.y + outer.height) - (visible.y + visible.height))
        .round()
        .clamp(0.0, 48.0) as i32;
    (
        tx.saturating_sub(inset_left),
        ty.saturating_sub(inset_top),
        tw.saturating_add(inset_left).saturating_add(inset_right),
        th.saturating_add(inset_top).saturating_add(inset_bottom),
    )
}

fn get_outer_window_rect(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return None;
    }
    Some(Rect {
        x: r.left as f64,
        y: r.top as f64,
        width: (r.right - r.left) as f64,
        height: (r.bottom - r.top) as f64,
    })
}

pub fn move_window(
    params: &crate::backend::MoveWindowParams,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let win = resolve_target_window(&params.app, params.window_id)?;
    let hwnd = win.hwnd;
    let wid = hwnd_to_i64(hwnd);
    assert_input_allowed_for_pid(win.pid)?;
    assert_window_responds(hwnd, &params.app)?;

    let cur = get_hwnd_rect(hwnd).unwrap_or(win.bounds);
    let cur_outer = get_outer_window_rect(hwnd).unwrap_or(cur);
    let layout = list_displays()?;
    let (tx, ty) = if let Some(d_raw) = params.display.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Some(did) = resolve_display_id(&layout.displays, d_raw) else {
            let avail: Vec<&str> = layout.displays.iter().map(|d| d.id.as_str()).collect();
            return Err(DesktopError::invalid_args(format!(
                "Unknown display `{d_raw}`. Available displays: {}",
                avail.join(", ")
            )));
        };
        let d = layout.displays.iter().find(|di| di.id == did).unwrap();
        (
            (d.work_area.x.round() as i32).saturating_add(params.x.unwrap_or(0)),
            (d.work_area.y.round() as i32).saturating_add(params.y.unwrap_or(0)),
        )
    } else {
        (
            params.x.unwrap_or_else(|| cur.x.round() as i32),
            params.y.unwrap_or_else(|| cur.y.round() as i32),
        )
    };

    let vb = layout.virtual_bounds;
    let tx64 = tx as i64;
    let ty64 = ty as i64;
    if tx64 < (vb.x.round() as i64 - 400)
        || ty64 < (vb.y.round() as i64 - 400)
        || tx64 > ((vb.x + vb.width).round() as i64 + 200)
        || ty64 > ((vb.y + vb.height).round() as i64 + 200)
    {
        return Err(DesktopError::invalid_args(format!(
            "Target position ({tx}, {ty}) is far outside virtual desktop bounds (x:{:.0}, y:{:.0}, w:{:.0}, h:{:.0})",
            vb.x, vb.y, vb.width, vb.height
        )));
    }

    if unsafe { IsIconic(hwnd) }.as_bool() || unsafe { IsZoomed(hwnd) }.as_bool() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let tw = params.width.unwrap_or_else(|| cur.width.round() as i32).max(120);
    let th = params.height.unwrap_or_else(|| cur.height.round() as i32).max(80);
    let (adj_x, adj_y, adj_w, adj_h) = compensate_dwm_frame_rect(tx, ty, tw, th, cur_outer, cur);
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
    if params.width.is_none() && params.height.is_none() {
        flags |= SWP_NOSIZE;
    }

    let ok = unsafe { SetWindowPos(hwnd, HWND::default(), adj_x, adj_y, adj_w, adj_h, flags) };
    if ok.is_err() {
        return Err(DesktopError::action_failed(format!(
            "SetWindowPos failed for window [{wid}]"
        )));
    }
    std::thread::sleep(Duration::from_millis(60));

    // Across mixed-DPI monitors, WM_DPICHANGED may resize/reposition the window or alter DWM
    // invisible border insets (e.g. 11px @150% -> 7px @100%); recompute insets on the destination
    // monitor and issue a second SetWindowPos pass if visible origin or requested size drifted.
    let mid = get_hwnd_rect(hwnd).unwrap_or(cur);
    let mid_outer = get_outer_window_rect(hwnd).unwrap_or(mid);
    let pos_drift = (mid.x - tx as f64).abs() > 1.0 || (mid.y - ty as f64).abs() > 1.0;
    let size_drift = (params.width.is_some() && (mid.width - tw as f64).abs() > 2.0)
        || (params.height.is_some() && (mid.height - th as f64).abs() > 2.0);
    if pos_drift || size_drift {
        let (adj_x2, adj_y2, adj_w2, adj_h2) =
            compensate_dwm_frame_rect(tx, ty, tw, th, mid_outer, mid);
        let mut flags2 = SWP_NOZORDER | SWP_NOACTIVATE;
        if params.width.is_none() && params.height.is_none() {
            flags2 |= SWP_NOSIZE;
        }
        let _ = unsafe { SetWindowPos(hwnd, HWND::default(), adj_x2, adj_y2, adj_w2, adj_h2, flags2) };
        std::thread::sleep(Duration::from_millis(50));
    }

    let after = get_hwnd_rect(hwnd).unwrap_or(mid);
    session.update_window_bounds(wid, after);
    let err_x = (after.x - tx as f64).abs();
    let err_y = (after.y - ty as f64).abs();
    if err_x > 10.0 || err_y > 10.0 {
        return Err(DesktopError::action_failed(format!(
            "move_window landed at ({:.0}, {:.0}) instead of ({tx}, {ty}) (bounds {:.0}x{:.0})",
            after.x, after.y, after.width, after.height
        )));
    }

    let mut notes: Vec<String> = Vec::new();
    if err_x > 0.5 || err_y > 0.5 {
        notes.push(format!("DPI-rounded from requested origin ({tx}, {ty})"));
    }
    if let Some(req_w) = params.width {
        if (after.width - req_w as f64).abs() > 1.0 {
            notes.push(format!(
                "width adjusted/clamped by OS from requested {req_w} to {:.0}",
                after.width
            ));
        }
    }
    if let Some(req_h) = params.height {
        if (after.height - req_h as f64).abs() > 1.0 {
            notes.push(format!(
                "height adjusted/clamped by OS from requested {req_h} to {:.0}",
                after.height
            ));
        }
    }
    let note_suffix = if notes.is_empty() {
        String::new()
    } else {
        format!(" ({})", notes.join("; "))
    };

    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredVerified,
        via: "set_window_pos".into(),
        message: format!(
            "Moved window [{wid}] to ({:.0}, {:.0}, {:.0}x{:.0}).{note_suffix}",
            after.x, after.y, after.width, after.height
        ),
        window_id: wid,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn click(
    params: &ClickParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;

    let has_elem = params.element_index.is_some() || params.element_id.is_some();
    let has_ocr = params
        .ocr_text
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let has_coords = params.x.is_some() || params.y.is_some();
    let target_modes = u8::from(has_elem) + u8::from(has_ocr) + u8::from(has_coords);
    if target_modes > 1 {
        return Err(DesktopError::invalid_args(
            "Provide only one target mode: element (`element_id`/`element_index`), `ocr_text`, or coordinates (`x`/`y`).",
        ));
    }

    if let Some(ocr_q) = params.ocr_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let (win, matched_lbl, rect) =
            resolve_ocr_text_target(&params.app, params.window_id, ocr_q, cfg, session)?;
        if cfg.safety_gate {
            safety::check_target_element("OcrText", &matched_lbl, &win.title, params.confirm)?;
        }
        assert_input_allowed_for_pid(win.pid)?;
        let (cx, cy) = rect.center();
        let wid = hwnd_to_i64(win.hwnd);
        let pre_hash = fast_pre_action_hash(session, wid, win.uia_hwnd, win.bounds);
        let method = params.click_method.as_str();
        if method == "accessibility" {
            return Err(DesktopError::invalid_args(
                "`click_method: \"accessibility\"` cannot be used with `ocr_text`.",
            ));
        }
        if method == "global" || (method == "auto" && cfg.allow_global_input) {
            if !cfg.allow_global_input {
                return Err(DesktopError::perm_denied(
                    "click_method `global` is disabled; enable Global Physical Input & Shortcuts.",
                ));
            }
            if verify_global_point(win.hwnd, win.bounds, cx.round() as i32, cy.round() as i32).is_err() {
                let _ = activate_window(win.hwnd);
            }
            verify_global_point(win.hwnd, win.bounds, cx.round() as i32, cy.round() as i32)?;
            let _mods = HeldModifiersGuard::press(&params.modifiers)?;
            send_global_click(
                cx.round() as i32,
                cy.round() as i32,
                &params.mouse_button,
                params.click_count,
                _mods.vks(),
            )?;
            post_action_pause(cfg, 30);
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "ocr_global".into(),
                message: format!(
                    "Clicked OCR text \"{matched_lbl}\" at ({:.0}, {:.0}) via global pointer.",
                    cx, cy
                ),
                window_id: wid,
                pre_action_tree_hash: pre_hash,
                allow_hash_verification: true,
                settle_after_action: false,
            });
        }
        post_client_click(
            win.hwnd,
            cx.round() as i32,
            cy.round() as i32,
            &params.mouse_button,
            params.click_count,
        )?;
        post_action_pause(cfg, 30);
        return Ok(ActionReceipt {
            delivery: DeliveryStatus::DeliveredUnverified,
            via: "ocr_app_post".into(),
            message: format!(
                "Clicked OCR text \"{matched_lbl}\" at ({:.0}, {:.0}) via app_post.",
                cx, cy
            ),
            window_id: wid,
            pre_action_tree_hash: pre_hash,
            allow_hash_verification: true,
            settle_after_action: false,
        });
    }

    if has_elem {
        let (cached, rec) = require_cached_element(
            session,
            &params.app,
            params.window_id,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        let hwnd = i64_to_hwnd(cached.window_id);
        check_sensitive_hwnd(hwnd, &cached.app_name, cfg)?;
        if cfg.safety_gate {
            safety::check_target_element(&rec.role, &rec.name, &cached.app_name, params.confirm)?;
        }
        assert_input_allowed_for_pid(cached.pid)?;
        assert_window_responds(hwnd, &params.app)?;

        let method = params.click_method.as_str();
        if method != "accessibility" && cfg.allow_global_input {
            let fg = unsafe { GetForegroundWindow() };
            let mut fg_pid = 0u32;
            unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
            if fg != hwnd && fg_pid != cached.pid {
                let _ = activate_window(hwnd);
            }
        }
        let pre_hash = fast_pre_action_hash(
            session,
            cached.window_id,
            i64_to_hwnd(rec.window_hwnd),
            cached.window_bounds,
        );

        if (method == "accessibility"
            || (method == "auto" && params.mouse_button == "left" && params.click_count == 1))
            && params.modifiers.is_empty()
        {
            let (uia, req) = create_uia_and_cache()?;
            let el = find_live_element(&uia, &req, &rec)?;
            let parent_combo = if rec.role.eq_ignore_ascii_case("ListItem") {
                find_expanded_combobox_for_listitem(&uia, &req, &el, &cached)
            } else {
                None
            };
            if let Ok(inv) = unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) } {
                unsafe { inv.Invoke() }.map_err(|e| DesktopError::uncertain(format!("UIA Invoke failed: {e}")))?;
                post_action_pause(cfg, 30);
                if let Some(receipt) = try_collapse_parent_combobox(
                    parent_combo,
                    &rec,
                    "UIA Invoke",
                    "uia_invoke",
                    cached.window_id,
                    pre_hash,
                ) {
                    return Ok(receipt);
                }
                return Ok(ActionReceipt {
                    delivery: DeliveryStatus::DeliveredUnverified,
                    via: "uia_invoke".into(),
                    message: format!("Clicked [{}] {} via UIA Invoke.", rec.index, rec.role),
                    window_id: cached.window_id,
                    pre_action_tree_hash: pre_hash,
                    allow_hash_verification: true,
                    settle_after_action: false,
                });
            }
            if let Ok(tog) = unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) } {
                let before_tog = unsafe { tog.CurrentToggleState() }.ok();
                unsafe { tog.Toggle() }.map_err(|e| DesktopError::uncertain(format!("UIA Toggle failed: {e}")))?;
                std::thread::sleep(Duration::from_millis(40));
                let after_tog = unsafe { tog.CurrentToggleState() }.ok();
                if before_tog.is_some() && after_tog == before_tog {
                    return Err(DesktopError::uncertain("Toggle state did not change"));
                }
                return Ok(ActionReceipt {
                    delivery: DeliveryStatus::DeliveredVerified,
                    via: "uia_toggle".into(),
                    message: format!("Toggled [{}] {} via UIA Toggle.", rec.index, rec.role),
                    window_id: cached.window_id,
                    pre_action_tree_hash: pre_hash,
                    allow_hash_verification: true,
                    settle_after_action: false,
                });
            }
            if let Ok(sel) = unsafe { el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) } {
                unsafe { sel.Select() }.map_err(|e| DesktopError::uncertain(format!("UIA Select failed: {e}")))?;
                std::thread::sleep(Duration::from_millis(40));
                if let Some(receipt) = try_collapse_parent_combobox(
                    parent_combo,
                    &rec,
                    "UIA SelectionItem",
                    "uia_select",
                    cached.window_id,
                    pre_hash,
                ) {
                    return Ok(receipt);
                }
                let is_sel = unsafe { sel.CurrentIsSelected() }
                    .map(|b| b.as_bool())
                    .unwrap_or(false);
                return Ok(ActionReceipt {
                    delivery: if is_sel {
                        DeliveryStatus::DeliveredVerified
                    } else {
                        DeliveryStatus::DeliveredUnverified
                    },
                    via: "uia_select".into(),
                    message: format!("Selected [{}] {} via UIA SelectionItem.", rec.index, rec.role),
                    window_id: cached.window_id,
                    pre_action_tree_hash: pre_hash,
                    allow_hash_verification: true,
                    settle_after_action: false,
                });
            }
            if !rec.is_password {
                if let Ok(leg) = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                        UIA_LegacyIAccessiblePatternId,
                    )
                } {
                    let has_def = unsafe { leg.CurrentDefaultAction() }
                        .is_ok_and(|a| !a.is_empty());
                    if has_def {
                        unsafe { leg.DoDefaultAction() }.map_err(|e| {
                            DesktopError::uncertain(format!("UIA LegacyIAccessible DoDefaultAction failed: {e}"))
                        })?;
                        post_action_pause(cfg, 30);
                        return Ok(ActionReceipt {
                            delivery: DeliveryStatus::DeliveredUnverified,
                            via: "uia_legacy_default".into(),
                            message: format!(
                                "Clicked [{}] {} via UIA LegacyIAccessible DoDefaultAction.",
                                rec.index, rec.role
                            ),
                            window_id: cached.window_id,
                            pre_action_tree_hash: pre_hash,
                            allow_hash_verification: true,
                            settle_after_action: false,
                        });
                    }
                }
            }
            if method == "accessibility" {
                return Err(DesktopError::not_supported(format!(
                    "Element [{}] ({}) does not expose an accessibility click pattern",
                    rec.index, rec.role
                )));
            }
        }

        if method == "auto" && !has_clickable_action(&rec.actions) && is_non_clickable_role(&rec.role) {
            return Err(DesktopError::not_supported(format!(
                "Element [{}] ({}) is a non-interactive container/text element with no accessibility click action; target a child control, pass explicit `x`/`y` coordinates, or set `click_method: \"global\"`.",
                rec.index, rec.role
            )));
        }

        let verb = click_verb(&params.mouse_button, params.click_count);
        let b = rec.bounds.ok_or_else(|| {
            DesktopError::state_unavailable("Element has no bounding rectangle for pointer click")
        })?;
        let (cx, cy) = b.center();
        let target_hwnd = if rec.native_hwnd != 0 {
            i64_to_hwnd(rec.native_hwnd)
        } else {
            hwnd
        };

        if method == "global" || (method == "auto" && cfg.allow_global_input) {
            if !cfg.allow_global_input {
                return Err(DesktopError::perm_denied(
                    "click_method `global` is disabled; enable Global Physical Input & Shortcuts in Waystone -> Desktop Pilot -> Setup / Configure (or unset WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=0).",
                ));
            }
            if verify_global_point(hwnd, cached.window_bounds, cx.round() as i32, cy.round() as i32).is_err() {
                let _ = activate_window(hwnd);
            }
            verify_global_point(hwnd, cached.window_bounds, cx.round() as i32, cy.round() as i32)?;
            let _mods = HeldModifiersGuard::press(&params.modifiers)?;
            send_global_click(
                cx.round() as i32,
                cy.round() as i32,
                &params.mouse_button,
                params.click_count,
                _mods.vks(),
            )?;
            post_action_pause(cfg, 30);
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "global".into(),
                message: format!("{verb} [{}] {} via global pointer.", rec.index, rec.role),
                window_id: cached.window_id,
                pre_action_tree_hash: pre_hash,
                allow_hash_verification: true,
                settle_after_action: false,
            });
        }

        post_client_click(
            target_hwnd,
            cx.round() as i32,
            cy.round() as i32,
            &params.mouse_button,
            params.click_count,
        )?;
        post_action_pause(cfg, 30);
        return Ok(ActionReceipt {
            delivery: DeliveryStatus::DeliveredUnverified,
            via: "app_post".into(),
            message: format!("{verb} [{}] {} via app_post.", rec.index, rec.role),
            window_id: cached.window_id,
            pre_action_tree_hash: pre_hash,
            allow_hash_verification: true,
            settle_after_action: false,
        });
    }

    // Coordinate click
    let (Some(x), Some(y)) = (params.x, params.y) else {
        return Err(DesktopError::invalid_args(
            "Provide either `element_index` or both `x` and `y` coordinates",
        ));
    };
    if params.click_method == "accessibility" {
        return Err(DesktopError::invalid_args(
            "`click_method: \"accessibility\"` requires `element_index`",
        ));
    }

    let win = resolve_target_window(&params.app, params.window_id)?;
    let win_hwnd = win.hwnd;
    let wid = hwnd_to_i64(win_hwnd);
    let pid = win.pid;
    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(&win.exe_stem, &win.title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Input blocked for sensitive credential/security application.",
        ));
    }
    safety::check_app_scope(&win.exe_stem, &win.title, &cfg.allowed_apps)?;
    let (bounds, img_meta) = resolve_fresh_coord_context(&win, params.coord_space, session)?;
    assert_input_allowed_for_pid(pid)?;
    assert_window_responds(win_hwnd, &params.app)?;

    let (sx, sy) = resolve_point_to_screen(
        x,
        y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        bounds,
        img_meta.as_deref(),
    )?;
    let sxi = sx.round() as i32;
    let syi = sy.round() as i32;

    let explicit_verify = params.verify_patch == Some(true);
    let verify_meta = if explicit_verify {
        let sid = params
            .screenshot_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DesktopError::invalid_args(
                    "`verify_patch: true` requires `screenshot_id` from a prior `get_app_state(include_screenshot: true)` call.",
                )
            })?;
        let matched = img_meta
            .as_ref()
            .filter(|m| m.screenshot_id == sid)
            .cloned()
            .or_else(|| {
                session
                    .get_screenshot(sid)
                    .filter(|c| c.window_id == wid)
                    .and_then(|c| c.image_meta)
            })
            .or_else(|| {
                session
                    .get_screen_screenshot(sid)
                    .map(|c| c.image_meta)
            });
        let Some(meta) = matched else {
            return Err(DesktopError::stale(format!(
                "Unknown or expired `screenshot_id` `{sid}` for `verify_patch: true`; call `get_app_state(include_screenshot: true)` again."
            )));
        };
        Some(meta)
    } else if cfg.verify_visual_patch
        && matches!(params.coord_space, CoordSpace::Screenshot | CoordSpace::Normalized)
    {
        img_meta.clone()
    } else {
        None
    };

    if let Some(ref meta) = verify_meta {
        if meta.patch_grid.len() == 256 && bounds.width > 0.0 && bounds.height > 0.0 {
            let norm_x = (sx - bounds.x) / bounds.width;
            let norm_y = (sy - bounds.y) / bounds.height;
            if let Some(live_luma) = sample_live_cell_luma(win_hwnd, sxi, syi, bounds) {
                if !patch_cell_matches(&meta.patch_grid, norm_x, norm_y, live_luma, 36) {
                    return Err(DesktopError::stale(
                        "Visual target under click coordinates changed since last observation; call `get_app_state` again.",
                    ));
                }
            } else if explicit_verify {
                return Err(DesktopError::state_unavailable(
                    "Unable to sample live visual patch for `verify_patch: true`; re-observe with `get_app_state`.",
                ));
            }
        } else if explicit_verify {
            return Err(DesktopError::stale(
                "Cached screenshot lacks visual patch metadata for `verify_patch: true`; call `get_app_state(include_screenshot: true)` again.",
            ));
        }
    }

    let hit_info = create_uia_and_cache()
        .ok()
        .and_then(|(uia, _)| resolve_uia_hit_element(&uia, sxi, syi, win_hwnd));
    if cfg.safety_gate {
        if let Some((ref hit_role, ref hit_name)) = hit_info {
            safety::check_target_element(hit_role, hit_name, &win.title, params.confirm)?;
        }
    }

    let verb = click_verb(&params.mouse_button, params.click_count);
    let pre_hash = fast_pre_action_hash(session, wid, win.uia_hwnd, bounds);
    let hit_suffix = hit_info
        .as_ref()
        .filter(|(_, n)| !n.is_empty())
        .map(|(r, n)| format!(" [hit: {r} \"{}\"]", limit_text(&redact_secrets_in_text(n), TextLimit::Chars(32))))
        .unwrap_or_default();

    if params.click_method == "global" || (params.click_method == "auto" && cfg.allow_global_input) {
        if !cfg.allow_global_input {
            return Err(DesktopError::perm_denied(
                "click_method `global` is disabled; enable Global Physical Input & Shortcuts in Waystone -> Desktop Pilot -> Setup / Configure (or unset WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=0).",
            ));
        }
        if verify_global_point(win_hwnd, bounds, sxi, syi).is_err() {
            let _ = activate_window(win_hwnd);
        }
        verify_global_point(win_hwnd, bounds, sxi, syi)?;
        let _mods = HeldModifiersGuard::press(&params.modifiers)?;
        send_global_click(sxi, syi, &params.mouse_button, params.click_count, _mods.vks())?;
        post_action_pause(cfg, 30);
        return Ok(ActionReceipt {
            delivery: DeliveryStatus::DeliveredUnverified,
            via: "global".into(),
            message: format!("{verb} ({x:.0}, {y:.0}) via global pointer.{hit_suffix}"),
            window_id: wid,
            pre_action_tree_hash: pre_hash,
            allow_hash_verification: true,
            settle_after_action: false,
        });
    }

    post_client_click(win_hwnd, sxi, syi, &params.mouse_button, params.click_count)?;
    post_action_pause(cfg, 30);
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "app_post".into(),
        message: format!("{verb} ({x:.0}, {y:.0}) via app_post.{hit_suffix}"),
        window_id: wid,
        pre_action_tree_hash: pre_hash,
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn hover(
    params: &HoverParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;

    let (win_hwnd, uia_hwnd, wid, bounds, sx, sy) = if let Some(ocr_q) = params
        .ocr_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (win, _lbl, rect) =
            resolve_ocr_text_target(&params.app, params.window_id, ocr_q, cfg, session)?;
        assert_input_allowed_for_pid(win.pid)?;
        let (cx, cy) = rect.center();
        (
            win.hwnd,
            win.uia_hwnd,
            hwnd_to_i64(win.hwnd),
            win.bounds,
            cx,
            cy,
        )
    } else if params.element_index.is_some() || params.element_id.is_some() {
        let (cached, rec) = require_cached_element(
            session,
            &params.app,
            params.window_id,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        assert_input_allowed_for_pid(cached.pid)?;
        let b = rec.bounds.ok_or_else(|| {
            DesktopError::state_unavailable("Element has no bounding rectangle to hover")
        })?;
        let (cx, cy) = b.center();
        (
            i64_to_hwnd(cached.window_id),
            i64_to_hwnd(rec.window_hwnd),
            cached.window_id,
            cached.window_bounds,
            cx,
            cy,
        )
    } else if let (Some(x), Some(y)) = (params.x, params.y) {
        let win = resolve_target_window(&params.app, params.window_id)?;
        let (bounds, img_meta) = resolve_fresh_coord_context(&win, params.coord_space, session)?;
        assert_input_allowed_for_pid(win.pid)?;
        let (sx, sy) = resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            bounds,
            img_meta.as_deref(),
        )?;
        (
            win.hwnd,
            win.uia_hwnd,
            hwnd_to_i64(win.hwnd),
            bounds,
            sx,
            sy,
        )
    } else {
        return Err(DesktopError::invalid_args(
            "Provide either an element target (`element_id`/`element_index`) or coordinates (`x`/`y`).",
        ));
    };

    assert_window_responds(win_hwnd, &params.app)?;
    let sxi = sx.round() as i32;
    let syi = sy.round() as i32;
    let pre_hash = fast_pre_action_hash(session, wid, uia_hwnd, bounds);

    let hover_method = params.hover_method.trim().to_ascii_lowercase();
    if !matches!(hover_method.as_str(), "auto" | "app_post" | "global") {
        return Err(DesktopError::invalid_args(format!(
            "`hover_method` must be `auto`, `app_post`, or `global` (got `{}`)",
            params.hover_method
        )));
    }
    let use_global = hover_method == "global"
        || (hover_method == "auto" && cfg.allow_global_input);
    if use_global {
        if !cfg.allow_global_input {
            return Err(DesktopError::perm_denied(
                "hover_method `global` is disabled; enable Global Physical Input & Shortcuts.",
            ));
        }
        let (ax, ay) = screen_to_virtual_abs(sxi, syi);
        let inp = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: ax,
                    dy: ay,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: EVENT_TAG,
                },
            },
        }];
        if unsafe { SendInput(&inp, std::mem::size_of::<INPUT>() as i32) } == 0 {
            return Err(DesktopError::action_failed("SendInput hover move failed"));
        }
        if params.dwell_ms > 0 {
            std::thread::sleep(Duration::from_millis(params.dwell_ms.min(5000)));
        }
        return Ok(ActionReceipt {
            delivery: DeliveryStatus::DeliveredUnverified,
            via: "global".into(),
            message: format!("Hovered at ({sxi}, {syi}) via global pointer."),
            window_id: wid,
            pre_action_tree_hash: pre_hash,
            allow_hash_verification: true,
            settle_after_action: false,
        });
    }

    let mut pt = POINT { x: sxi, y: syi };
    unsafe {
        let _ = ScreenToClient(win_hwnd, &mut pt);
        let lp = LPARAM(((pt.y & 0xFFFF) << 16 | (pt.x & 0xFFFF)) as isize);
        let _ = PostMessageW(win_hwnd, WM_MOUSEMOVE, WPARAM(0), lp);
    }
    if params.dwell_ms > 0 {
        std::thread::sleep(Duration::from_millis(params.dwell_ms.min(5000)));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "app_post".into(),
        message: format!("Hovered at ({sxi}, {syi}) via WM_MOUSEMOVE."),
        window_id: wid,
        pre_action_tree_hash: pre_hash,
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn perform_secondary_action(
    params: &SecondaryActionParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    let _com = ComGuard::init()?;
    let (cached, rec) = require_cached_element(
        session,
        &params.app,
        params.window_id,
        params.element_index,
        params.element_id.as_deref(),
    )?;
    check_sensitive_hwnd(i64_to_hwnd(cached.window_id), &cached.app_name, cfg)?;
    if cfg.safety_gate {
        safety::check_target_element(&rec.role, &rec.name, &cached.app_name, params.confirm)?;
    }
    assert_input_allowed_for_pid(cached.pid)?;
    let pre_hash = fast_pre_action_hash(
        session,
        cached.window_id,
        i64_to_hwnd(rec.window_hwnd),
        cached.window_bounds,
    );
    let (uia, req) = create_uia_and_cache()?;
    let el = find_live_element(&uia, &req, &rec)?;
    let act = params.action.trim().to_ascii_lowercase();

    match act.as_str() {
        "invoke" | "press" => {
            if let Ok(p) = unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) } {
                unsafe { p.Invoke() }.map_err(|e| DesktopError::uncertain(format!("Invoke failed: {e}")))?;
            } else if !rec.is_password {
                let leg = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                        UIA_LegacyIAccessiblePatternId,
                    )
                }
                .map_err(|_| DesktopError::not_supported("Element does not support `invoke`"))?;
                unsafe { leg.DoDefaultAction() }
                    .map_err(|e| DesktopError::uncertain(format!("Legacy DoDefaultAction failed: {e}")))?;
            } else {
                return Err(DesktopError::not_supported("Element does not support `invoke`"));
            }
        }
        "default_action" => {
            if rec.is_password {
                return Err(DesktopError::perm_denied(
                    "Legacy default_action is disabled on password fields",
                ));
            }
            let leg = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                    UIA_LegacyIAccessiblePatternId,
                )
            }
            .map_err(|_| DesktopError::not_supported("Element does not support `default_action`"))?;
            unsafe { leg.DoDefaultAction() }
                .map_err(|e| DesktopError::uncertain(format!("Legacy DoDefaultAction failed: {e}")))?;
        }
        "toggle" => {
            let p = unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }
                .map_err(|_| DesktopError::not_supported("Element does not support `toggle`"))?;
            let before = unsafe { p.CurrentToggleState() }.ok();
            unsafe { p.Toggle() }.map_err(|e| DesktopError::uncertain(format!("Toggle failed: {e}")))?;
            if let Some(b) = before {
                let after = unsafe { p.CurrentToggleState() }.ok();
                if after == Some(b) {
                    return Err(DesktopError::uncertain("Toggle state did not change"));
                }
            }
        }
        "select" => {
            let p = unsafe { el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) }
                .map_err(|_| DesktopError::not_supported("Element does not support `select`"))?;
            unsafe { p.Select() }.map_err(|e| DesktopError::uncertain(format!("Select failed: {e}")))?;
        }
        "expand" => {
            let p = unsafe { el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) }
                .map_err(|_| DesktopError::not_supported("Element does not support `expand`"))?;
            if unsafe { p.CurrentExpandCollapseState() }.ok() != Some(ExpandCollapseState_Expanded) {
                unsafe { p.Expand() }.map_err(|e| DesktopError::uncertain(format!("Expand failed: {e}")))?;
            }
        }
        "collapse" => {
            let p = unsafe { el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) }
                .map_err(|_| DesktopError::not_supported("Element does not support `collapse`"))?;
            if unsafe { p.CurrentExpandCollapseState() }.ok() != Some(ExpandCollapseState_Collapsed) {
                unsafe { p.Collapse() }.map_err(|e| DesktopError::uncertain(format!("Collapse failed: {e}")))?;
            }
        }
        "focus" => {
            unsafe { el.SetFocus() }.map_err(|e| DesktopError::action_failed(format!("SetFocus failed: {e}")))?;
        }
        "scroll_into_view" => {
            let p = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId)
            }
            .map_err(|_| {
                DesktopError::not_supported("Element does not support `scroll_into_view` (ScrollItemPattern)")
            })?;
            unsafe { p.ScrollIntoView() }
                .map_err(|e| DesktopError::uncertain(format!("ScrollIntoView failed: {e}")))?;
        }
        "increment" | "decrement" => {
            let p = unsafe { el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) }
                .map_err(|_| DesktopError::not_supported("Element does not support range increment/decrement"))?;
            let cur = unsafe { p.CurrentValue() }.unwrap_or(0.0);
            let small_change = unsafe { p.CurrentSmallChange() }.unwrap_or(1.0);
            let min_v = unsafe { p.CurrentMinimum() }.ok();
            let max_v = unsafe { p.CurrentMaximum() }.ok();
            let next = compute_range_step(cur, small_change, min_v, max_v, act == "increment");
            unsafe { p.SetValue(next) }.map_err(|e| DesktopError::uncertain(format!("Range SetValue failed: {e}")))?;
        }
        other => {
            return Err(DesktopError::invalid_args(format!(
                "Unsupported action `{other}` (supported: invoke, default_action, toggle, select, expand, collapse, focus, scroll_into_view, increment, decrement)"
            )));
        }
    }

    let verified = act == "toggle" || act == "expand" || act == "collapse";
    if !verified {
        std::thread::sleep(Duration::from_millis(60));
    }
    Ok(ActionReceipt {
        delivery: if verified {
            DeliveryStatus::DeliveredVerified
        } else {
            DeliveryStatus::DeliveredUnverified
        },
        via: format!("uia:{act}"),
        message: format!("Performed `{act}` on [{}] {}.", rec.index, rec.role),
        window_id: cached.window_id,
        pre_action_tree_hash: pre_hash,
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn scroll(
    params: &ScrollParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let dir = params.direction.trim().to_ascii_lowercase();
    if !matches!(dir.as_str(), "up" | "down" | "left" | "right") {
        return Err(DesktopError::invalid_args(
            "`direction` must be `up`, `down`, `left`, or `right`",
        ));
    }
    if !params.pages.is_finite() || params.pages <= 0.0 {
        return Err(DesktopError::invalid_args(
            "`pages` must be a finite number greater than 0",
        ));
    }

    let has_elem = params.element_index.is_some() || params.element_id.is_some();
    let has_coords = params.x.is_some() || params.y.is_some();
    if has_elem && has_coords {
        return Err(DesktopError::invalid_args(
            "Provide either an element target (`element_id`/`element_index`) or coordinates (`x`/`y`), not both.",
        ));
    }

    if has_elem {
        let (cached, rec) = require_cached_element(
            session,
            &params.app,
            params.window_id,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        assert_input_allowed_for_pid(cached.pid)?;
        let (uia, req) = create_uia_and_cache()?;
        let el = find_live_element(&uia, &req, &rec)?;
        if let Ok(sp) = unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) } {
            let before_v = unsafe { sp.CurrentVerticalScrollPercent() }.ok();
            let before_h = unsafe { sp.CurrentHorizontalScrollPercent() }.ok();
            let amount_v = match (dir.as_str(), params.pages >= 0.5) {
                ("up", true) => ScrollAmount_LargeDecrement,
                ("up", false) => ScrollAmount_SmallDecrement,
                ("down", true) => ScrollAmount_LargeIncrement,
                ("down", false) => ScrollAmount_SmallIncrement,
                _ => ScrollAmount_NoAmount,
            };
            let amount_h = match (dir.as_str(), params.pages >= 0.5) {
                ("left", true) => ScrollAmount_LargeDecrement,
                ("left", false) => ScrollAmount_SmallDecrement,
                ("right", true) => ScrollAmount_LargeIncrement,
                ("right", false) => ScrollAmount_SmallIncrement,
                _ => ScrollAmount_NoAmount,
            };
            let steps = params.pages.abs().ceil().clamp(1.0, 10.0) as usize;
            for _ in 0..steps {
                unsafe { sp.Scroll(amount_h, amount_v) }
                    .map_err(|e| DesktopError::uncertain(format!("UIA Scroll failed: {e}")))?;
            }
            let mut moved = false;
            let mut last_v = before_v;
            let mut last_h = before_h;
            let poll_end = Instant::now() + Duration::from_millis(300);
            while Instant::now() < poll_end {
                std::thread::sleep(Duration::from_millis(50));
                let cur_v = unsafe { sp.CurrentVerticalScrollPercent() }.ok();
                let cur_h = unsafe { sp.CurrentHorizontalScrollPercent() }.ok();
                if (before_v.is_some() && cur_v != before_v)
                    || (before_h.is_some() && cur_h != before_h)
                {
                    moved = true;
                }
                if moved && cur_v == last_v && cur_h == last_h {
                    break;
                }
                last_v = cur_v;
                last_h = cur_h;
            }
            return Ok(ActionReceipt {
                delivery: if moved {
                    DeliveryStatus::DeliveredVerified
                } else {
                    DeliveryStatus::DeliveredUnverified
                },
                via: "uia_scroll".into(),
                message: format!("Scrolled [{}] {} `{dir}` via UIA ScrollPattern.", rec.index, rec.role),
                window_id: cached.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: true,
            });
        }

        // Fallback to WM_MOUSEWHEEL / WM_MOUSEHWHEEL
        let hwnd = if rec.native_hwnd != 0 {
            i64_to_hwnd(rec.native_hwnd)
        } else {
            i64_to_hwnd(cached.window_id)
        };
        let top_hwnd = i64_to_hwnd(cached.window_id);
        let pre_hash = fast_pre_action_hash(session, cached.window_id, top_hwnd, cached.window_bounds);
        let (sx, sy) = rec
            .bounds
            .map(|b| b.center())
            .unwrap_or_else(|| cached.window_bounds.center());
        let delta = compute_scroll_wheel_delta(params.pages, cached.window_bounds, 1.0, &dir);
        post_wheel(hwnd, sx.round() as i32, sy.round() as i32, &dir, delta)?;
        return Ok(ActionReceipt {
            delivery: DeliveryStatus::DeliveredUnverified,
            via: "app_post_wheel".into(),
            message: format!("Scrolled [{}] `{dir}` via window wheel message.", rec.index),
            window_id: cached.window_id,
            pre_action_tree_hash: pre_hash,
            allow_hash_verification: false,
            settle_after_action: true,
        });
    }

    let (Some(x), Some(y)) = (params.x, params.y) else {
        return Err(DesktopError::invalid_args(
            "Provide `element_index` or both `x` and `y` coordinates for `scroll`",
        ));
    };
    let win = resolve_target_window(&params.app, params.window_id)?;
    let hwnd = win.hwnd;
    let wid = hwnd_to_i64(hwnd);
    let pid = win.pid;
    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(&win.exe_stem, &win.title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Input blocked for sensitive credential/security application.",
        ));
    }
    safety::check_app_scope(&win.exe_stem, &win.title, &cfg.allowed_apps)?;
    let (bounds, img_meta) = resolve_fresh_coord_context(&win, params.coord_space, session)?;
    assert_input_allowed_for_pid(pid)?;
    let (sx, sy) = resolve_point_to_screen(
        x,
        y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        bounds,
        img_meta.as_deref(),
    )?;
    let sxi = sx.round() as i32;
    let syi = sy.round() as i32;
    let delta = compute_scroll_wheel_delta(params.pages, bounds, win.scale_factor.unwrap_or(1.0), &dir);

    if cfg.allow_global_input {
        if verify_global_point(hwnd, bounds, sxi, syi).is_err() {
            let _ = activate_window(hwnd);
        }
        if verify_global_point(hwnd, bounds, sxi, syi).is_ok() {
            let pre_hash = fast_pre_action_hash(session, wid, hwnd, bounds);
            let (ax, ay) = screen_to_virtual_abs(sxi, syi);
            let (flag, signed_delta) = match dir.as_str() {
                "up" => (MOUSEEVENTF_WHEEL, delta),
                "down" => (MOUSEEVENTF_WHEEL, -delta),
                "right" => (MOUSEEVENTF_HWHEEL, delta),
                _ => (MOUSEEVENTF_HWHEEL, -delta),
            };
            let move_input = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: ax,
                        dy: ay,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                        time: 0,
                        dwExtraInfo: EVENT_TAG,
                    },
                },
            }];
            unsafe { SendInput(&move_input, std::mem::size_of::<INPUT>() as i32) };
            std::thread::sleep(Duration::from_millis(25));
            let wheel_input = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: signed_delta as u32,
                        dwFlags: flag,
                        time: 0,
                        dwExtraInfo: EVENT_TAG,
                    },
                },
            }];
            unsafe { SendInput(&wheel_input, std::mem::size_of::<INPUT>() as i32) };
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "global_wheel".into(),
                message: format!("Scrolled `{dir}` at ({x:.0}, {y:.0}) via global wheel."),
                window_id: wid,
                pre_action_tree_hash: pre_hash,
                allow_hash_verification: false,
                settle_after_action: true,
            });
        }
    }

    let pre_hash = fast_pre_action_hash(session, wid, hwnd, bounds);
    post_wheel(hwnd, sxi, syi, &dir, delta)?;
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "app_post_wheel".into(),
        message: format!("Scrolled `{dir}` at ({x:.0}, {y:.0}) via app_post."),
        window_id: wid,
        pre_action_tree_hash: pre_hash,
        allow_hash_verification: false,
        settle_after_action: true,
    })
}

pub(super) fn compute_scroll_wheel_delta(
    pages: f64,
    window_bounds: Rect,
    scale_factor: f64,
    dir: &str,
) -> i32 {
    let sf = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let notches_per_page = match dir {
        "left" | "right" => {
            let viewport_css_px = (window_bounds.width / sf).max(240.0);
            ((viewport_css_px * 0.75) / 100.0).clamp(3.0, 12.0)
        }
        _ => {
            let viewport_css_px = ((window_bounds.height / sf) - 120.0).max(240.0);
            ((viewport_css_px * 0.85) / 100.0).clamp(3.0, 12.0)
        }
    };
    let total_notches = (pages.abs().clamp(0.05, 10.0) * notches_per_page).clamp(0.5, 30.0);
    ((WHEEL_DELTA as f64) * total_notches).round() as i32
}

pub(super) fn post_wheel(hwnd: HWND, sx: i32, sy: i32, dir: &str, delta: i32) -> Result<(), DesktopError> {
    let delta_i16 = delta.clamp(1, i16::MAX as i32) as i16;
    let (msg, signed_delta) = match dir {
        "up" => (WM_MOUSEWHEEL, delta_i16),
        "down" => (WM_MOUSEWHEEL, -delta_i16),
        "right" => (WM_MOUSEHWHEEL, delta_i16),
        _ => (WM_MOUSEHWHEEL, -delta_i16),
    };
    let wparam = WPARAM((signed_delta as u16 as usize) << 16);
    let lparam = LPARAM(((sy & 0xFFFF) << 16 | (sx & 0xFFFF)) as isize);
    unsafe {
        let _ = PostMessageW(hwnd, msg, wparam, lparam);
    }
    Ok(())
}

pub fn drag(
    params: &DragParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let win = resolve_target_window(&params.app, params.window_id)?;
    let hwnd = win.hwnd;
    let wid = hwnd_to_i64(hwnd);
    let pid = win.pid;
    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(&win.exe_stem, &win.title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Input blocked for sensitive credential/security application.",
        ));
    }
    safety::check_app_scope(&win.exe_stem, &win.title, &cfg.allowed_apps)?;
    let (bounds, img_meta) = resolve_fresh_coord_context(&win, params.coord_space, session)?;
    assert_input_allowed_for_pid(pid)?;
    assert_window_responds(hwnd, &params.app)?;

    let (fx, fy) = if params.from_element_index.is_some() || params.from_element_id.is_some() {
        let (_cached, rec) = require_cached_element(
            session,
            &params.app,
            Some(wid),
            params.from_element_index,
            params.from_element_id.as_deref(),
        )?;
        let b = rec.bounds.ok_or_else(|| {
            DesktopError::state_unavailable("Source drag element has no bounding rectangle")
        })?;
        b.center()
    } else if let (Some(x), Some(y)) = (params.from_x, params.from_y) {
        resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            bounds,
            img_meta.as_deref(),
        )?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide source drag target (`from_element_id`/`from_element_index` or `from_x`/`from_y`)",
        ));
    };
    let (tx, ty) = if params.to_element_index.is_some() || params.to_element_id.is_some() {
        let (_cached, rec) = require_cached_element(
            session,
            &params.app,
            Some(wid),
            params.to_element_index,
            params.to_element_id.as_deref(),
        )?;
        let b = rec.bounds.ok_or_else(|| {
            DesktopError::state_unavailable("Destination drag element has no bounding rectangle")
        })?;
        b.center()
    } else if let (Some(x), Some(y)) = (params.to_x, params.to_y) {
        resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            bounds,
            img_meta.as_deref(),
        )?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide destination drag target (`to_element_id`/`to_element_index` or `to_x`/`to_y`)",
        ));
    };
    let fxi = fx.round() as i32;
    let fyi = fy.round() as i32;
    let txi = tx.round() as i32;
    let tyi = ty.round() as i32;

    if cfg.allow_global_input {
        let _mods = HeldModifiersGuard::press(&params.modifiers)?;
        if !is_pid_or_hwnd_foreground(hwnd, pid) {
            let _ = activate_window(hwnd);
        }
        verify_global_point(hwnd, bounds, fxi, fyi)?;
        let before_rect = get_hwnd_rect(hwnd).unwrap_or(bounds);
        const WM_NCHITTEST_MSG: u32 = 0x0084;
        let mut hit_res = 0usize;
        let hit_lp = LPARAM(((fyi & 0xFFFF) << 16 | (fxi & 0xFFFF)) as isize);
        let _ = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_NCHITTEST_MSG,
                WPARAM(0),
                hit_lp,
                SMTO_ABORTIFHUNG,
                150,
                Some(&mut hit_res),
            )
        };
        let top_y = before_rect.y.round() as i64;
        let in_top_44px = (fyi as i64) >= top_y && ((fyi as i64) - top_y) <= 44;
        let is_titlebar_drag = hit_res == 2 || in_top_44px;

        let (down_flag, up_flag) = match params.mouse_button.to_ascii_lowercase().as_str() {
            "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        };

        let pre_hash = fast_pre_action_hash(session, wid, hwnd, bounds);
        let uia_opt = create_uia_and_cache().ok();
        let pre_selection = uia_opt
            .as_ref()
            .and_then(|(uia, _)| read_focus_and_selection(uia, pid, TextLimit::Default500).1);

        let (ax0, ay0) = screen_to_virtual_abs(fxi, fyi);
        let (ax1, ay1) = screen_to_virtual_abs(txi, tyi);
        let send_mouse = |dx: i32, dy: i32, flags| {
            let inp = [INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: 0,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: EVENT_TAG,
                    },
                },
            }];
            unsafe { SendInput(&inp, std::mem::size_of::<INPUT>() as i32) };
        };
        let mut monitor = ScopedInputMonitor::start_with_kill_latch(cfg.kill_latched.clone());
        if let Some(m) = monitor.as_mut() {
            m.set_expected_pointer(fxi, fyi);
        }
        send_mouse(ax0, ay0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
        std::thread::sleep(Duration::from_millis(20));
        if let Some(m) = monitor.as_mut() {
            m.check_user_takeover()?;
        }
        send_mouse(0, 0, down_flag);
        std::thread::sleep(Duration::from_millis(35));
        let steps = params.steps.clamp(1, 60);
        let total_ms = params.duration_ms.min(5000);
        let step_delay = (total_ms / steps as u64).max(1);
        for s in 1..=steps {
            let t = s as f64 / steps as f64;
            let px = (fxi as f64 + (txi as f64 - fxi as f64) * t).round() as i32;
            let py = (fyi as f64 + (tyi as f64 - fyi as f64) * t).round() as i32;
            if let Some(m) = monitor.as_mut() {
                if let Err(err) = m.check_user_takeover() {
                    send_mouse(0, 0, up_flag);
                    return Err(err);
                }
                m.set_expected_pointer(px, py);
            }
            let cx = (ax0 as f64 + (ax1 as f64 - ax0 as f64) * t).round() as i32;
            let cy = (ay0 as f64 + (ay1 as f64 - ay0 as f64) * t).round() as i32;
            send_mouse(cx, cy, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
            std::thread::sleep(Duration::from_millis(step_delay));
        }
        std::thread::sleep(Duration::from_millis(25));
        send_mouse(0, 0, up_flag);
        drop(monitor);
        post_action_pause(cfg, 30);

        let after_rect = get_hwnd_rect(hwnd).unwrap_or(before_rect);
        let moved_x = after_rect.x - before_rect.x;
        let moved_y = after_rect.y - before_rect.y;
        let window_moved = moved_x.abs() > 2.0 || moved_y.abs() > 2.0;
        if window_moved {
            session.update_window_bounds(wid, after_rect);
        }

        if is_titlebar_drag {
            if !window_moved {
                return Err(DesktopError::action_failed(
                    "Window drag did not move the window (no-op); retry after focusing or use `move_window` for exact placement.",
                ));
            }
            let exp_dx = txi as f64 - fxi as f64;
            let exp_dy = tyi as f64 - fyi as f64;
            let err_x = (moved_x - exp_dx).abs();
            let err_y = (moved_y - exp_dy).abs();
            if err_x > 12.0 || err_y > 12.0 {
                return Err(DesktopError::action_failed(format!(
                    "Window drag landed off target by ({err_x:.0},{err_y:.0}) px (expected delta ({exp_dx:.0},{exp_dy:.0}), actual ({moved_x:.0},{moved_y:.0}), new bounds ({:.0},{:.0},{:.0}x{:.0})); use `move_window` for exact placement across mixed-DPI monitors.",
                    after_rect.x, after_rect.y, after_rect.width, after_rect.height
                )));
            }
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredVerified,
                via: "global".into(),
                message: format!(
                    "Dragged window [{wid}] to ({:.0},{:.0},{:.0}x{:.0}) via global pointer path.",
                    after_rect.x, after_rect.y, after_rect.width, after_rect.height
                ),
                window_id: wid,
                pre_action_tree_hash: pre_hash,
                allow_hash_verification: true,
                settle_after_action: false,
            });
        }

        let mut selection_changed = false;
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(40));
            let after_selection = uia_opt
                .as_ref()
                .and_then(|(uia, _)| read_focus_and_selection(uia, pid, TextLimit::Default500).1);
            if after_selection.is_some() && after_selection != pre_selection {
                selection_changed = true;
                break;
            }
        }

        return Ok(ActionReceipt {
            delivery: if selection_changed || window_moved {
                DeliveryStatus::DeliveredVerified
            } else {
                DeliveryStatus::DeliveredUnverified
            },
            via: "global".into(),
            message: format!(
                "Drag delivered via global pointer path from ({:.0},{:.0}) to ({:.0},{:.0}).",
                fx, fy, tx, ty
            ),
            window_id: wid,
            pre_action_tree_hash: pre_hash,
            allow_hash_verification: true,
            settle_after_action: false,
        });
    }

    let mut p0 = POINT { x: fxi, y: fyi };
    let mut p1 = POINT { x: txi, y: tyi };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut p0);
        let _ = ScreenToClient(hwnd, &mut p1);
    }
    let lp0 = LPARAM(((p0.y & 0xFFFF) << 16 | (p0.x & 0xFFFF)) as isize);
    let lp1 = LPARAM(((p1.y & 0xFFFF) << 16 | (p1.x & 0xFFFF)) as isize);
    let (wm_down, wm_up, wparam_down) = match params.mouse_button.to_ascii_lowercase().as_str() {
        "right" => (WM_RBUTTONDOWN, WM_RBUTTONUP, 2usize),
        "middle" => (WM_MBUTTONDOWN, WM_MBUTTONUP, 16usize),
        _ => (WM_LBUTTONDOWN, WM_LBUTTONUP, 1usize),
    };
    unsafe {
        let _ = PostMessageW(hwnd, WM_MOUSEMOVE, WPARAM(0), lp0);
        let _ = PostMessageW(hwnd, wm_down, WPARAM(wparam_down), lp0);
        let _ = PostMessageW(hwnd, WM_MOUSEMOVE, WPARAM(wparam_down), lp1);
        let _ = PostMessageW(hwnd, wm_up, WPARAM(0), lp1);
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "app_post".into(),
        message: "Drag delivered via app_post (window-server drags require WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1).".into(),
        window_id: wid,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub(super) fn push_vk_tap(inputs: &mut Vec<INPUT>, vk: VIRTUAL_KEY) {
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: KEYBD_EVENT_FLAGS(0),
                time: 0,
                dwExtraInfo: EVENT_TAG,
            },
        },
    });
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: EVENT_TAG,
            },
        },
    });
}

pub(super) fn send_global_unicode_text(
    text: &str,
    mut monitor: Option<&mut ScopedInputMonitor>,
) -> Result<(), DesktopError> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let chars: Vec<char> = normalized.chars().collect();
    let chunks: Vec<&[char]> = chars.chunks(40).collect();
    let num_chunks = chunks.len();
    let multi_chunk = num_chunks > 1;
    for (idx, chunk) in chunks.into_iter().enumerate() {
        if let Some(m) = monitor.as_deref_mut() {
            m.check_user_takeover()?;
        }
        let mut inputs = Vec::with_capacity(chunk.len() * 4);
        for &ch in chunk {
            match ch {
                '\n' => push_vk_tap(&mut inputs, VK_RETURN),
                '\t' => push_vk_tap(&mut inputs, VK_TAB),
                _ => {
                    let mut buf = [0u16; 2];
                    let units = ch.encode_utf16(&mut buf);
                    if units.len() == 2 {
                        // Surrogate pair: [hi DOWN, lo DOWN, hi UP, lo UP]
                        for &u in units.iter() {
                            inputs.push(INPUT {
                                r#type: INPUT_KEYBOARD,
                                Anonymous: INPUT_0 {
                                    ki: KEYBDINPUT {
                                        wVk: VIRTUAL_KEY(0),
                                        wScan: u,
                                        dwFlags: KEYEVENTF_UNICODE,
                                        time: 0,
                                        dwExtraInfo: EVENT_TAG,
                                    },
                                },
                            });
                        }
                        for &u in units.iter() {
                            inputs.push(INPUT {
                                r#type: INPUT_KEYBOARD,
                                Anonymous: INPUT_0 {
                                    ki: KEYBDINPUT {
                                        wVk: VIRTUAL_KEY(0),
                                        wScan: u,
                                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                        time: 0,
                                        dwExtraInfo: EVENT_TAG,
                                    },
                                },
                            });
                        }
                    } else {
                        let u = units[0];
                        inputs.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(0),
                                    wScan: u,
                                    dwFlags: KEYEVENTF_UNICODE,
                                    time: 0,
                                    dwExtraInfo: EVENT_TAG,
                                },
                            },
                        });
                        inputs.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(0),
                                    wScan: u,
                                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                    time: 0,
                                    dwExtraInfo: EVENT_TAG,
                                },
                            },
                        });
                    }
                }
            }
        }
        if !inputs.is_empty() {
            let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
            if sent == 0 {
                return Err(DesktopError::action_failed("SendInput type_text failed"));
            }
        }
        if multi_chunk && idx + 1 < num_chunks {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(())
}

pub(super) fn matches_single_variant(before: &str, after: &str, expected: &str) -> bool {
    if expected.is_empty() || after == before {
        return false;
    }
    let mut start = 0usize;
    while let Some(rel) = after[start..].find(expected) {
        let pos = start + rel;
        let prefix = &after[..pos];
        let suffix = &after[pos + expected.len()..];
        if before.starts_with(prefix)
            && before.ends_with(suffix)
            && prefix.len() + suffix.len() <= before.len()
        {
            return true;
        }
        if let Some(next_ch) = after[pos..].chars().next() {
            start = pos + next_ch.len_utf8();
        } else {
            break;
        }
    }
    false
}

pub(super) fn matches_inserted_text(before: &str, after: &str, expected: &str) -> bool {
    if matches_single_variant(before, after, expected) {
        return true;
    }
    if expected.contains('\n') {
        let crlf = expected.replace('\n', "\r\n");
        if matches_single_variant(before, after, &crlf) {
            return true;
        }
        let cr = expected.replace('\n', "\r");
        if matches_single_variant(before, after, &cr) {
            return true;
        }
    }
    false
}

pub(super) fn preview_for_error(s: &str) -> String {
    let scrubbed = redact_secrets_in_text(s);
    let shown = limit_text(&scrubbed, TextLimit::Chars(60));
    format!("{shown:?} (len={})", s.chars().count())
}

pub(super) fn read_uia_value(el: &IUIAutomationElement) -> Option<String> {
    let vp = unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }.ok()?;
    unsafe { vp.CurrentValue() }.ok().map(|b| b.to_string())
}

fn send_global_vk(vk: VIRTUAL_KEY, extended: bool) -> Result<(), DesktopError> {
    let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let ext_flag = if extended {
        KEYEVENTF_EXTENDEDKEY
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: ext_flag,
                    time: 0,
                    dwExtraInfo: EVENT_TAG,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: scan,
                    dwFlags: ext_flag | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: EVENT_TAG,
                },
            },
        },
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err(DesktopError::action_failed("SendInput keyboard event failed"));
    }
    Ok(())
}

pub fn type_text(
    params: &TypeTextParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    if params.text.is_empty() {
        return Err(DesktopError::invalid_args(
            "`text` must not be empty; use `set_value` with \"\" to clear a field.",
        ));
    }
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let mut live_el: Option<IUIAutomationElement> = None;
    let mut before_val: Option<String> = None;
    let mut is_password = false;
    let mut focused_desc = String::new();
    let mut el_role = String::new();

    let (hwnd, win_hwnd, pid, win_class, win_exe, win_title) = if params.element_index.is_some() || params.element_id.is_some() {
        let (c, rec) = require_cached_element(
            session,
            &params.app,
            params.window_id,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        assert_input_allowed_for_pid(c.pid)?;
        is_password = rec.is_password;
        el_role = rec.role.clone();
        focused_desc = if rec.name.is_empty() {
            format!("[{}] {}", rec.index, rec.role)
        } else {
            format!("[{}] {} \"{}\"", rec.index, rec.role, limit_text(&rec.name, TextLimit::Chars(40)))
        };
        let (uia, req) = create_uia_and_cache()?;
        let el = find_live_element(&uia, &req, &rec)?;
        if !is_password {
            before_val = read_uia_value(&el);
        }
        let _ = unsafe { el.SetFocus() };
        live_el = Some(el);
        let top_hwnd = i64_to_hwnd(c.window_id);
        let target = if rec.native_hwnd != 0 {
            i64_to_hwnd(rec.native_hwnd)
        } else {
            top_hwnd
        };
        (
            target,
            top_hwnd,
            c.pid,
            get_class_name_str(top_hwnd),
            c.app_name.clone(),
            get_window_text_str(top_hwnd),
        )
    } else {
        let w = resolve_target_window(&params.app, params.window_id)?;
        (w.hwnd, w.hwnd, w.pid, w.class_name, w.exe_stem, w.title)
    };
    if cfg.safety_mode.is_active() {
        if safety::is_sensitive_app_denylist(&win_exe, &win_title, &cfg.sensitive_app_denylist) {
            return Err(DesktopError::perm_denied(
                "[SafetyGate] Input blocked for sensitive credential/security application.",
            ));
        }
        let is_term = safety::is_terminal_context(&el_role, &win_class, &win_exe);
        safety::check_type_text(&params.text, is_term, params.confirm)?;
        if params.submit && !params.confirm && (cfg.safety_mode.is_strict() || is_term) {
            return Err(DesktopError::perm_denied(
                "[SafetyGate] Confirmation required (retry with `confirm: true`): `submit: true` presses Return after typing and may submit/execute.",
            ));
        }
    }
    safety::check_app_scope(&win_exe, &win_title, &cfg.allowed_apps)?;
    assert_input_allowed_for_pid(pid)?;
    assert_window_responds(win_hwnd, &params.app)?;

    let input_mode = params.input_mode.trim().to_ascii_lowercase();
    let want_paste = input_mode == "paste";
    let use_global = params.key_method == "global"
        || want_paste
        || params.clear_first
        || params.submit
        || (params.key_method == "auto" && cfg.allow_global_input);

    if !use_global {
        for u in params.text.encode_utf16() {
            let mut res = 0usize;
            unsafe {
                let _ = SendMessageTimeoutW(
                    hwnd,
                    WM_CHAR,
                    WPARAM(u as usize),
                    LPARAM(1),
                    SMTO_ABORTIFHUNG,
                    1000,
                    Some(&mut res),
                );
            }
        }
        if let Some(ref el) = live_el {
            if !is_password {
                std::thread::sleep(Duration::from_millis(40));
                if let Some(after) = read_uia_value(el) {
                    if matches_inserted_text(before_val.as_deref().unwrap_or(""), &after, &params.text) {
                        return Ok(ActionReceipt {
                            delivery: DeliveryStatus::DeliveredVerified,
                            via: "app_post_wm_char".into(),
                            message: format!(
                                "Typed and verified {} char(s) via WM_CHAR.",
                                params.text.chars().count()
                            ),
                            window_id: hwnd_to_i64(win_hwnd),
                            pre_action_tree_hash: None,
                            allow_hash_verification: false,
                            settle_after_action: false,
                        });
                    }
                    return Err(DesktopError::uncertain(format!(
                        "WM_CHAR did not match expected text (expected {}, got {}); enable Global Physical Input or use `set_value`.",
                        preview_for_error(&params.text),
                        preview_for_error(&after)
                    )));
                }
            }
        }
        return Ok(ActionReceipt {
            delivery: DeliveryStatus::DeliveredUnverified,
            via: "app_post_wm_char".into(),
            message: format!("Typed {} char(s) via WM_CHAR.", params.text.chars().count()),
            window_id: hwnd_to_i64(win_hwnd),
            pre_action_tree_hash: None,
            allow_hash_verification: false,
            settle_after_action: false,
        });
    }

    if !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "key_method `global` is disabled; enable Global Physical Input & Shortcuts in Waystone -> Desktop Pilot -> Setup / Configure (or unset WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=0).",
        ));
    }
    ensure_no_user_modifiers_held(&[])?;

    if !ensure_foreground_with_retry(win_hwnd, pid)? {
        return Err(DesktopError::action_failed(
            "Target app could not be brought to the foreground for global keyboard input after retries; call `focus_window` first and retry.",
        ));
    }
    if let Some(ref el) = live_el {
        let _ = unsafe { el.SetFocus() };
        std::thread::sleep(Duration::from_millis(20));
    } else if let Ok((uia, _)) = create_uia_and_cache() {
        if let Ok(focused) = unsafe { uia.GetFocusedElement() } {
            let f_pid = unsafe { focused.CurrentProcessId() }.unwrap_or(0) as u32;
            if f_pid == pid {
                let ctrl = unsafe { focused.CurrentControlType() }
                    .map(|c| control_type_name(c.0))
                    .unwrap_or("Control");
                let fname = unsafe { focused.CurrentName() }
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                focused_desc = if fname.is_empty() {
                    format!("focused {ctrl}")
                } else {
                    format!("focused {ctrl} \"{}\"", limit_text(&fname, TextLimit::Chars(40)))
                };
                is_password = unsafe { focused.CurrentIsPassword() }
                    .map(|b| b.as_bool())
                    .unwrap_or(false);
                if !is_password {
                    before_val = read_uia_value(&focused);
                }
                live_el = Some(focused);
            }
        }
    }

    if params.clear_first {
        let _ctrl = HeldModifiersGuard::press(&[Modifier::Ctrl])?;
        send_global_vk(VIRTUAL_KEY(0x41), false)?; // Ctrl+A
        drop(_ctrl);
        std::thread::sleep(Duration::from_millis(20));
        send_global_vk(VK_BACK, false)?;
        std::thread::sleep(Duration::from_millis(25));
        before_val = Some(String::new());
    }

    let via_label = if want_paste {
        let saved_clip = clipboard_op(
            &crate::backend::ClipboardParams {
                action: "read".into(),
                text: None,
            },
            &DesktopConfig {
                safety_mode: crate::safety::SafetyMode::Off,
                ..cfg.clone()
            },
        )
        .ok();
        clipboard_op(
            &crate::backend::ClipboardParams {
                action: "write".into(),
                text: Some(params.text.clone()),
            },
            cfg,
        )?;
        let paste_res = (|| -> Result<(), DesktopError> {
            let _ctrl = HeldModifiersGuard::press(&[Modifier::Ctrl])?;
            send_global_vk(VIRTUAL_KEY(0x56), false)?; // Ctrl+V
            Ok(())
        })();
        std::thread::sleep(Duration::from_millis(60));
        if let Some(prev_txt) = saved_clip {
            let _ = clipboard_op(
                &crate::backend::ClipboardParams {
                    action: "write".into(),
                    text: Some(prev_txt),
                },
                cfg,
            );
        }
        paste_res?;
        "clipboard_paste"
    } else {
        let mut monitor = if params.text.chars().count() > 40 {
            ScopedInputMonitor::start_with_kill_latch(cfg.kill_latched.clone())
        } else {
            None
        };
        send_global_unicode_text(&params.text, monitor.as_mut())?;
        drop(monitor);
        "global_unicode"
    };

    if params.submit {
        std::thread::sleep(Duration::from_millis(25));
        send_global_vk(VK_RETURN, false)?;
        return Ok(ActionReceipt {
            delivery: DeliveryStatus::DeliveredUnverified,
            via: format!("{via_label}+submit"),
            message: format!(
                "Typed {} char(s) via {via_label} and pressed Return.",
                params.text.chars().count()
            ),
            window_id: hwnd_to_i64(win_hwnd),
            pre_action_tree_hash: None,
            allow_hash_verification: true,
            settle_after_action: false,
        });
    }

    if let Some(ref el) = live_el {
        if !is_password {
            let has_value_pattern = before_val.is_some() || read_uia_value(el).is_some();
            if has_value_pattern {
                let before_s = before_val.as_deref().unwrap_or("");
                let total_ms = 600 + ((params.text.chars().count() as u64) * 4).min(2400);
                let start = Instant::now();
                let deadline = start + Duration::from_millis(total_ms);
                let mut last_seen = before_s.to_string();
                let mut last_change_at = start;
                let mut saw_change = false;

                loop {
                    if let Some(cur) = read_uia_value(el) {
                        if matches_inserted_text(before_s, &cur, &params.text) {
                            return Ok(ActionReceipt {
                                delivery: DeliveryStatus::DeliveredVerified,
                                via: via_label.into(),
                                message: format!(
                                    "Typed and verified {} char(s) via {via_label}.",
                                    params.text.chars().count()
                                ),
                                window_id: hwnd_to_i64(win_hwnd),
                                pre_action_tree_hash: None,
                                allow_hash_verification: false,
                                settle_after_action: false,
                            });
                        }
                        if cur != last_seen {
                            if cur != before_s {
                                saw_change = true;
                            }
                            last_seen = cur;
                            last_change_at = Instant::now();
                        } else if saw_change
                            && last_change_at.elapsed() >= Duration::from_millis(250)
                            && start.elapsed() >= Duration::from_millis(250)
                        {
                            let target_label = if focused_desc.is_empty() {
                                "target field".to_string()
                            } else {
                                focused_desc.clone()
                            };
                            return Err(DesktopError::action_failed(format!(
                                "Typed text mismatch in {target_label} after input settled: expected {}, got {} (control may have dropped newlines or non-BMP characters; use `set_value` if needed).",
                                preview_for_error(&params.text),
                                preview_for_error(&last_seen)
                            )));
                        }
                    }
                    if Instant::now() >= deadline {
                        let target_label = if focused_desc.is_empty() {
                            "target field".to_string()
                        } else {
                            focused_desc.clone()
                        };
                        return Err(DesktopError::action_failed(format!(
                            "Typed text in {target_label} did not match expected value within {}ms: expected {}, got {} (use `set_value` if needed).",
                            total_ms,
                            preview_for_error(&params.text),
                            preview_for_error(&last_seen)
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
        }
    }

    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: via_label.into(),
        message: format!("Typed {} char(s) via {via_label}.", params.text.chars().count()),
        window_id: hwnd_to_i64(win_hwnd),
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn press_key(
    params: &PressKeyParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let parsed = parse_key_spec(&params.key)?;
    let (vk, vk_needs_shift) = if let Some((v, needs_shift)) = to_windows_vk(parsed.key) {
        (v, needs_shift)
    } else if let KeyCode::Char(c) = parsed.key {
        let mut buf = [0u16; 2];
        let units = c.encode_utf16(&mut buf);
        if units.len() == 1 {
            let hkl = unsafe { GetKeyboardLayout(0) };
            let scan = unsafe { VkKeyScanExW(units[0], hkl) };
            if scan != -1 {
                let lo = (scan & 0xFF) as u16;
                let hi = (scan >> 8) & 0xFF;
                (lo, (hi & 1) != 0)
            } else {
                return Err(DesktopError::invalid_args(format!(
                    "No Windows Virtual-Key mapping for `{}`",
                    params.key
                )));
            }
        } else {
            return Err(DesktopError::invalid_args(format!(
                "No Windows Virtual-Key mapping for `{}`",
                params.key
            )));
        }
    } else {
        return Err(DesktopError::invalid_args(format!(
            "No Windows Virtual-Key mapping for `{}`",
            params.key
        )));
    };

    let w = resolve_target_window(&params.app, params.window_id)?;
    let focused_label = create_uia_and_cache().ok().and_then(|(uia, _)| {
        let focused = unsafe { uia.GetFocusedElement() }.ok()?;
        let f_pid = unsafe { focused.CurrentProcessId() }.unwrap_or(0) as u32;
        if f_pid != w.pid {
            return None;
        }
        unsafe { focused.CurrentName() }
            .ok()
            .map(|b| b.to_string())
            .filter(|s| !s.is_empty())
    });
    if cfg.safety_mode.is_active() {
        let is_sensitive = safety::is_sensitive_app_denylist(
            &w.exe_stem,
            &w.title,
            &cfg.sensitive_app_denylist,
        );
        if is_sensitive {
            return Err(DesktopError::perm_denied(
                "[SafetyGate] Input blocked for sensitive credential/security application.",
            ));
        }
        let is_term = safety::is_terminal_context("", &w.class_name, &w.exe_stem);
        safety::check_shortcut_exfiltration(&parsed, is_term || is_sensitive, cfg.safety_mode, params.confirm)?;
        if cfg.safety_mode.is_strict() {
            safety::check_press_key(&parsed, focused_label.as_deref(), Some(&w.title), params.confirm)?;
        }
    }
    let (hwnd, pid, win_bounds) = (w.hwnd, w.pid, w.bounds);
    assert_input_allowed_for_pid(pid)?;
    assert_window_responds(hwnd, &params.app)?;
    let pre_hash = fast_pre_action_hash(session, hwnd_to_i64(hwnd), hwnd, win_bounds);

    let needs_auto_shift = vk_needs_shift
        && (parsed.modifiers.is_empty()
            || !matches!(parsed.key, KeyCode::Char(c) if c.is_ascii_uppercase()));
    let use_global = params.key_method == "global"
        || (params.key_method == "auto"
            && (!parsed.modifiers.is_empty() || needs_auto_shift)
            && cfg.allow_global_input);
    if use_global {
        if !cfg.allow_global_input {
            return Err(DesktopError::perm_denied(
                "key_method `global` is disabled; enable Global Physical Input & Shortcuts in Waystone -> Desktop Pilot -> Setup / Configure (or unset WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=0).",
            ));
        }
        ensure_no_user_modifiers_held(&[])?;
        if !ensure_foreground_with_retry(hwnd, pid)? {
            return Err(DesktopError::action_failed(
                "Target app could not be brought to the foreground for global key press after retries; call `focus_window` first and retry.",
            ));
        }
        let mut chord_mods = parsed.modifiers.clone();
        if needs_auto_shift && !chord_mods.contains(&Modifier::Shift) {
            chord_mods.push(Modifier::Shift);
        }
        let _mod_guard = HeldModifiersGuard::press(&chord_mods)?;
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let ext_flag = if crate::keys::is_windows_extended_vk(vk) {
            KEYEVENTF_EXTENDEDKEY
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        let inputs = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: scan,
                        dwFlags: ext_flag,
                        time: 0,
                        dwExtraInfo: EVENT_TAG,
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: scan,
                        dwFlags: KEYEVENTF_KEYUP | ext_flag,
                        time: 0,
                        dwExtraInfo: EVENT_TAG,
                    },
                },
            },
        ];
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent != inputs.len() as u32 {
            return Err(DesktopError::action_failed("SendInput press_key failed"));
        }
        if !chord_mods.is_empty() {
            std::thread::sleep(Duration::from_millis(15));
        }
        drop(_mod_guard);
        return Ok(ActionReceipt {
            delivery: DeliveryStatus::DeliveredUnverified,
            via: "global".into(),
            message: format!("Pressed `{}` via global SendInput.", params.key),
            window_id: hwnd_to_i64(hwnd),
            pre_action_tree_hash: pre_hash,
            allow_hash_verification: true,
            settle_after_action: false,
        });
    }

    if !parsed.modifiers.is_empty() {
        return Err(DesktopError::not_supported(
            "Modifier key combinations cannot be delivered via window messages while Global Physical Input is disabled; enable it in Waystone -> Desktop Pilot -> Setup / Configure.",
        ));
    }

    let tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
    let mut gti = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let key_hwnd = if tid != 0 && unsafe { GetGUIThreadInfo(tid, &mut gti) }.is_ok() && !gti.hwndFocus.0.is_null() {
        gti.hwndFocus
    } else {
        hwnd
    };
    unsafe {
        let _ = PostMessageW(key_hwnd, WM_KEYDOWN, WPARAM(vk as usize), LPARAM(1));
        if let KeyCode::Char(c) = parsed.key {
            let _ = PostMessageW(key_hwnd, WM_CHAR, WPARAM(c as usize), LPARAM(1));
        }
        let _ = PostMessageW(key_hwnd, WM_KEYUP, WPARAM(vk as usize), LPARAM(0xC000_0001));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "app_post".into(),
        message: format!("Pressed `{}` via WM_KEYDOWN/WM_KEYUP.", params.key),
        window_id: hwnd_to_i64(hwnd),
        pre_action_tree_hash: pre_hash,
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn set_value(
    params: &SetValueParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    let _com = ComGuard::init()?;
    let (cached, rec) = require_cached_element(
        session,
        &params.app,
        params.window_id,
        params.element_index,
        params.element_id.as_deref(),
    )?;
    check_sensitive_hwnd(i64_to_hwnd(cached.window_id), &cached.app_name, cfg)?;
    if cfg.safety_mode.is_active() {
        if !params.value.is_empty() {
            let is_term = safety::is_terminal_context(&rec.role, &rec.class_name, &cached.app_name);
            safety::check_type_text(&params.value, is_term, params.confirm)?;
        }
        if cfg.safety_mode.is_strict() {
            safety::check_target_element(&rec.role, &rec.name, &cached.app_name, params.confirm)?;
        }
    }
    assert_input_allowed_for_pid(cached.pid)?;
    let (uia, req) = create_uia_and_cache()?;
    let el = find_live_element(&uia, &req, &rec)?;

    if let Ok(vp) = unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) } {
        let is_ro = unsafe { vp.CurrentIsReadOnly() }
            .map(|b| b.as_bool())
            .unwrap_or(false);
        if is_ro {
            return Err(DesktopError::disabled(format!(
                "Element [{}] is read-only",
                rec.index
            )));
        }
        let bstr = BSTR::from(params.value.as_str());
        unsafe { vp.SetValue(&bstr) }
            .map_err(|e| DesktopError::uncertain(format!("ValuePattern.SetValue failed: {e}")))?;

        if rec.is_password {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "uia_value".into(),
                message: format!(
                    "Set value on password field [{}] {} (read-back skipped).",
                    rec.index, rec.role
                ),
                window_id: cached.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }

        let deadline = Instant::now() + Duration::from_millis(600);
        loop {
            if let Ok(cur) = unsafe { vp.CurrentValue() } {
                if cur == params.value {
                    return Ok(ActionReceipt {
                        delivery: DeliveryStatus::DeliveredVerified,
                        via: "uia_value".into(),
                        message: format!("Set and verified value on [{}] {}.", rec.index, rec.role),
                        window_id: cached.window_id,
                        pre_action_tree_hash: None,
                        allow_hash_verification: false,
                        settle_after_action: false,
                    });
                }
            }
            if Instant::now() >= deadline {
                return Err(DesktopError::uncertain(format!(
                    "Value write on [{}] {} could not be verified within 600ms; inspect state before retrying.",
                    rec.index, rec.role
                )));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    if let Ok(rp) = unsafe { el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) } {
        let num = params
            .value
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| {
                DesktopError::invalid_args(format!(
                    "Element [{}] expects a finite numeric value for RangeValuePattern",
                    rec.index
                ))
            })?;
        unsafe { rp.SetValue(num) }
            .map_err(|e| DesktopError::uncertain(format!("RangeValuePattern.SetValue failed: {e}")))?;
        let actual = unsafe { rp.CurrentValue() }.unwrap_or(f64::NAN);
        if (actual - num).abs() < 1e-3 {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredVerified,
                via: "uia_range_value".into(),
                message: format!("Set and verified range value {num} on [{}].", rec.index),
                window_id: cached.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
        return Err(DesktopError::uncertain(
            "Range value write did not match read-back; observe before retrying.",
        ));
    }

    Err(DesktopError::not_supported(format!(
        "Element [{}] ({}) does not expose ValuePattern or RangeValuePattern",
        rec.index, rec.role
    )))
}

pub fn manage_window(
    params: &crate::backend::ManageWindowParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let win = resolve_target_window(&params.app, params.window_id)?;
    let hwnd = win.hwnd;
    let wid = hwnd_to_i64(hwnd);
    assert_input_allowed_for_pid(win.pid)?;
    assert_window_responds(hwnd, &params.app)?;

    match params.action.as_str() {
        "minimize" => unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        },
        "maximize" => unsafe {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        },
        "restore" => unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        },
        "close" => {
            if cfg.safety_mode.is_active() && !params.confirm {
                return Err(DesktopError::perm_denied(
                    "[SafetyGate] Confirmation required (retry with `confirm: true`): closing a window.",
                ));
            }
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        "snap_left" | "snap_right" | "center" => {
            if unsafe { IsIconic(hwnd) }.as_bool() || unsafe { IsZoomed(hwnd) }.as_bool() {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
            let layout = list_displays()?;
            let mon = win
                .display_id
                .as_deref()
                .and_then(|id| layout.displays.iter().find(|d| d.id == id))
                .or_else(|| layout.displays.iter().find(|d| d.is_primary))
                .or_else(|| layout.displays.first())
                .ok_or_else(|| DesktopError::state_unavailable("No displays found"))?;
            let wa = mon.work_area;
            let (tx, ty, tw, th) = match params.action.as_str() {
                "snap_left" => (
                    wa.x.round() as i32,
                    wa.y.round() as i32,
                    (wa.width / 2.0).round() as i32,
                    wa.height.round() as i32,
                ),
                "snap_right" => (
                    (wa.x + wa.width / 2.0).round() as i32,
                    wa.y.round() as i32,
                    (wa.width / 2.0).round() as i32,
                    wa.height.round() as i32,
                ),
                _ => {
                    let cur = get_hwnd_rect(hwnd).unwrap_or(win.bounds);
                    let w = (cur.width.round() as i32).min(wa.width.round() as i32).max(200);
                    let h = (cur.height.round() as i32).min(wa.height.round() as i32).max(160);
                    (
                        (wa.x + (wa.width - w as f64) / 2.0).round() as i32,
                        (wa.y + (wa.height - h as f64) / 2.0).round() as i32,
                        w,
                        h,
                    )
                }
            };
            unsafe {
                let _ = SetWindowPos(hwnd, HWND::default(), tx, ty, tw, th, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        other => {
            return Err(DesktopError::invalid_args(format!(
                "Unsupported manage_window action `{other}`"
            )));
        }
    }

    if params.action == "close" {
        session.remove_window(wid);
    } else if let Some(after) = get_hwnd_rect(hwnd) {
        session.update_window_bounds(wid, after);
    }

    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredVerified,
        via: format!("manage_window:{}", params.action),
        message: format!("Window [{wid}] action `{}` completed.", params.action),
        window_id: wid,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub(super) struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub fn clipboard_op(
    params: &crate::backend::ClipboardParams,
    cfg: &DesktopConfig,
) -> Result<String, DesktopError> {
    const CF_UNICODETEXT_ID: u32 = 13;
    unsafe {
        OpenClipboard(HWND::default()).map_err(|e| {
            DesktopError::state_unavailable(format!("OpenClipboard failed: {e}"))
        })?;
    }
    let _guard = ClipboardGuard;

    match params.action.as_str() {
        "clear" => {
            unsafe { EmptyClipboard() }.map_err(|e| {
                DesktopError::action_failed(format!("EmptyClipboard failed: {e}"))
            })?;
            Ok("Clipboard cleared.".to_string())
        }
        "read" => unsafe {
            let handle = match GetClipboardData(CF_UNICODETEXT_ID) {
                Ok(h) => h,
                Err(_) => return Ok(String::new()),
            };
            let hmem = windows::Win32::Foundation::HGLOBAL(handle.0);
            let max_u16 = (GlobalSize(hmem) / std::mem::size_of::<u16>()).min(131_072);
            let ptr = GlobalLock(hmem) as *const u16;
            if ptr.is_null() || max_u16 == 0 {
                if !ptr.is_null() {
                    let _ = GlobalUnlock(hmem);
                }
                return Ok(String::new());
            }
            let slice = std::slice::from_raw_parts(ptr, max_u16);
            let len = slice.iter().position(|&u| u == 0).unwrap_or(max_u16);
            let text = String::from_utf16_lossy(&slice[..len]);
            let _ = GlobalUnlock(hmem);
            if cfg.safety_mode.is_active() {
                Ok(redact_secrets_in_text(&text).into_owned())
            } else {
                Ok(text)
            }
        },
        "write" => unsafe {
            let text = params.text.as_deref().unwrap_or("");
            EmptyClipboard().map_err(|e| {
                DesktopError::action_failed(format!("EmptyClipboard failed: {e}"))
            })?;
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = wide.len() * std::mem::size_of::<u16>();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| {
                DesktopError::action_failed(format!("GlobalAlloc failed: {e}"))
            })?;
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                let _ = windows::Win32::Foundation::GlobalFree(hmem);
                return Err(DesktopError::action_failed("GlobalLock failed"));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
            if SetClipboardData(
                CF_UNICODETEXT_ID,
                windows::Win32::Foundation::HANDLE(hmem.0),
            )
            .is_err()
            {
                let _ = windows::Win32::Foundation::GlobalFree(hmem);
                return Err(DesktopError::action_failed("SetClipboardData failed"));
            }
            Ok(format!("Wrote {} char(s) to clipboard.", text.chars().count()))
        },
        other => Err(DesktopError::invalid_args(format!(
            "Unsupported clipboard action `{other}`"
        ))),
    }
}

