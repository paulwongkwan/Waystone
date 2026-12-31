use super::*;
#[derive(Debug, Clone)]
pub(super) struct RawWindow {
    pub(super) hwnd: HWND,
    pub(super) uia_hwnd: HWND,
    pub(super) pid: u32,
    pub(super) process_start_time: Option<u64>,
    pub(super) title: String,
    pub(super) class_name: String,
    pub(super) exe_name: String,
    pub(super) exe_stem: String,
    pub(super) bounds: Rect,
    pub(super) is_focused: bool,
    pub(super) is_minimized: bool,
    pub(super) is_maximized: bool,
    pub(super) owner: HWND,
    pub(super) is_taskbar: bool,
    pub(super) taskbar_label: Option<String>,
    pub(super) is_elevated: bool,
    pub(super) display_id: Option<String>,
    pub(super) scale_factor: Option<f64>,
}

pub(super) fn hwnd_to_i64(hwnd: HWND) -> i64 {
    hwnd.0 as isize as i64
}

pub(super) fn i64_to_hwnd(id: i64) -> HWND {
    HWND(id as isize as *mut c_void)
}

pub(super) fn get_window_text_str(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 2];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

pub(super) fn get_class_name_str(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

pub(super) fn get_process_meta(pid: u32) -> (String, String, Option<u64>, bool) {
    if pid == 0 {
        return (String::new(), String::new(), None, false);
    }
    let Ok(proc_handle) = (unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid)
    }) else {
        return (String::new(), String::new(), None, false);
    };
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
    };
    let alive = unsafe { WaitForSingleObject(proc_handle, 0) } == WAIT_TIMEOUT;
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let times_ok = alive
        && unsafe { GetProcessTimes(proc_handle, &mut created, &mut exited, &mut kernel, &mut user) }
            .is_ok();
    let mut elevated = false;
    let mut token = windows::Win32::Foundation::HANDLE::default();
    if unsafe { OpenProcessToken(proc_handle, TOKEN_QUERY, &mut token) }.is_ok() {
        let mut info = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        if unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut info as *mut TOKEN_ELEVATION).cast::<c_void>()),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
        }
        .is_ok()
        {
            elevated = info.TokenIsElevated != 0;
        }
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(token);
        }
    }
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(proc_handle);
    }
    let start_time = if times_ok {
        let ticks = ((created.dwHighDateTime as u64) << 32) | (created.dwLowDateTime as u64);
        (ticks != 0).then_some(ticks)
    } else {
        None
    };
    if ok.is_err() || size == 0 {
        return (String::new(), String::new(), start_time, elevated);
    }
    let full = String::from_utf16_lossy(&buf[..size as usize]);
    let file_name = std::path::Path::new(&full)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let stem = std::path::Path::new(&full)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    (file_name, stem, start_time, elevated)
}

pub(super) fn resolve_uwp_core_window(
    frame_hwnd: HWND,
    frame_pid: u32,
    frame_exe: &str,
    class_name: &str,
) -> (u32, HWND) {
    if class_name != "ApplicationFrameWindow" || !frame_exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        return (frame_pid, frame_hwnd);
    }
    struct ChildCtx {
        frame_pid: u32,
        found: Option<(u32, HWND)>,
    }
    unsafe extern "system" fn child_proc(child: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut ChildCtx);
        let cls = get_class_name_str(child);
        if cls == "Windows.UI.Core.CoreWindow" {
            let mut cpid = 0u32;
            GetWindowThreadProcessId(child, Some(&mut cpid));
            if cpid != 0 && cpid != ctx.frame_pid {
                ctx.found = Some((cpid, child));
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut ctx = ChildCtx {
        frame_pid,
        found: None,
    };
    unsafe {
        let _ = EnumChildWindows(frame_hwnd, Some(child_proc), LPARAM(&mut ctx as *mut ChildCtx as isize));
    }
    ctx.found.unwrap_or((frame_pid, frame_hwnd))
}

pub(super) fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr.is_ok() && cloaked != 0
}

pub(super) fn get_hwnd_rect(hwnd: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    let got_dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut r as *mut RECT).cast::<c_void>(),
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if !got_dwm && unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return None;
    }
    Some(Rect {
        x: r.left as f64,
        y: r.top as f64,
        width: (r.right - r.left) as f64,
        height: (r.bottom - r.top) as f64,
    })
}

pub(super) fn rect_from_win32(r: RECT) -> Rect {
    Rect {
        x: r.left as f64,
        y: r.top as f64,
        width: (r.right - r.left) as f64,
        height: (r.bottom - r.top) as f64,
    }
}

pub(super) fn enum_displays_raw() -> Vec<(isize, DisplayInfo)> {
    ensure_per_monitor_dpi_aware();
    struct MonCtx {
        items: Vec<(isize, DisplayInfo)>,
    }

    unsafe extern "system" fn mon_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rc: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut MonCtx);
        let mut info = MONITORINFOEXW {
            monitorInfo: MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, (&mut info as *mut MONITORINFOEXW).cast()).as_bool() {
            return BOOL(1);
        }
        let nul_pos = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let name = String::from_utf16_lossy(&info.szDevice[..nul_pos]);
        let is_primary = (info.monitorInfo.dwFlags & 1) != 0;
        let bounds = rect_from_win32(info.monitorInfo.rcMonitor);
        let work_area = rect_from_win32(info.monitorInfo.rcWork);
        let mut dpi_x: u32 = 96;
        let mut dpi_y: u32 = 96;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err() {
            dpi_x = 96;
            dpi_y = 96;
        }
        let scale_factor = (dpi_x.max(1) as f64) / 96.0;
        ctx.items.push((
            hmon.0 as isize,
            DisplayInfo {
                id: String::new(),
                name,
                index: 0,
                is_primary,
                bounds,
                work_area,
                dpi_x,
                dpi_y,
                scale_factor,
            },
        ));
        BOOL(1)
    }

    let mut ctx = MonCtx { items: Vec::new() };
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(mon_proc),
            LPARAM(&mut ctx as *mut MonCtx as isize),
        );
    }

    ctx.items.sort_by(|a, b| {
        b.1.is_primary
            .cmp(&a.1.is_primary)
            .then_with(|| {
                a.1.bounds
                    .x
                    .partial_cmp(&b.1.bounds.x)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                a.1.bounds
                    .y
                    .partial_cmp(&b.1.bounds.y)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    for (idx, (_, d)) in ctx.items.iter_mut().enumerate() {
        d.index = idx + 1;
        d.id = format!("display-{}", idx + 1);
    }
    ctx.items
}

pub fn list_displays() -> Result<DisplayLayout, DesktopError> {
    let raw = enum_displays_raw();
    let displays: Vec<DisplayInfo> = raw.into_iter().map(|(_, d)| d).collect();
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) } as f64;
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) } as f64;
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) } as f64;
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) } as f64;
    let virtual_bounds = if vw > 0.0 && vh > 0.0 {
        Rect {
            x: vx,
            y: vy,
            width: vw,
            height: vh,
        }
    } else if !displays.is_empty() {
        let min_x = displays.iter().map(|d| d.bounds.x).fold(f64::INFINITY, f64::min);
        let min_y = displays.iter().map(|d| d.bounds.y).fold(f64::INFINITY, f64::min);
        let max_x = displays
            .iter()
            .map(|d| d.bounds.x + d.bounds.width)
            .fold(f64::NEG_INFINITY, f64::max);
        let max_y = displays
            .iter()
            .map(|d| d.bounds.y + d.bounds.height)
            .fold(f64::NEG_INFINITY, f64::max);
        Rect {
            x: min_x,
            y: min_y,
            width: (max_x - min_x).max(0.0),
            height: (max_y - min_y).max(0.0),
        }
    } else {
        Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        }
    };
    Ok(DisplayLayout {
        virtual_bounds,
        displays,
    })
}

pub(super) fn enum_visible_windows() -> Vec<RawWindow> {
    ensure_per_monitor_dpi_aware();
    let displays = enum_displays_raw();
    struct EnumCtx {
        fg: HWND,
        displays: Vec<(isize, DisplayInfo)>,
        pid_cache: HashMap<u32, (String, String, Option<u64>, bool)>,
        items: Vec<RawWindow>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        if is_window_cloaked(hwnd) {
            return BOOL(1);
        }
        let class_name = get_class_name_str(hwnd);
        let is_primary_taskbar = class_name == "Shell_TrayWnd";
        let is_secondary_taskbar = class_name == "Shell_SecondaryTrayWnd";
        let is_taskbar = is_primary_taskbar || is_secondary_taskbar;

        let title = get_window_text_str(hwnd);
        let Some(bounds) = get_hwnd_rect(hwnd) else {
            return BOOL(1);
        };
        if !is_taskbar && !bounds.is_non_empty() {
            return BOOL(1);
        }
        let mut raw_pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut raw_pid));
        let (raw_exe_name, _, raw_st, raw_elev) = ctx
            .pid_cache
            .entry(raw_pid)
            .or_insert_with(|| get_process_meta(raw_pid))
            .clone();
        let (pid, uia_hwnd) = resolve_uwp_core_window(hwnd, raw_pid, &raw_exe_name, &class_name);
        let (exe_name, exe_stem, process_start_time, is_elevated) = if pid == raw_pid {
            let entry = ctx.pid_cache.get(&raw_pid).unwrap();
            (entry.0.clone(), entry.1.clone(), raw_st, raw_elev)
        } else {
            ctx.pid_cache
                .entry(pid)
                .or_insert_with(|| get_process_meta(pid))
                .clone()
        };
        let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
        let is_minimized = IsIconic(hwnd).as_bool();
        let is_maximized = IsZoomed(hwnd).as_bool();
        let is_focused = hwnd == ctx.fg;

        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let (display_id, mut scale_factor) = ctx
            .displays
            .iter()
            .find(|(m, _)| *m == hmon.0 as isize)
            .map(|(_, d)| (Some(d.id.clone()), Some(d.scale_factor)))
            .unwrap_or((None, None));
        if scale_factor.is_none() {
            let win_dpi = GetDpiForWindow(hwnd);
            if win_dpi > 0 {
                scale_factor = Some((win_dpi as f64) / 96.0);
            }
        }

        ctx.items.push(RawWindow {
            hwnd,
            uia_hwnd,
            pid,
            process_start_time,
            title,
            class_name,
            exe_name,
            exe_stem,
            bounds,
            is_focused,
            is_minimized,
            is_maximized,
            owner,
            is_taskbar,
            taskbar_label: None,
            is_elevated,
            display_id,
            scale_factor,
        });
        BOOL(1)
    }

    let fg = unsafe { GetForegroundWindow() };
    let mut ctx = EnumCtx {
        fg,
        displays,
        pid_cache: HashMap::with_capacity(32),
        items: Vec::with_capacity(64),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }

    // Label taskbars left-to-right ("Taskbar", "Taskbar 2", "Taskbar 3", ...).
    let mut taskbar_indices: Vec<usize> = ctx
        .items
        .iter()
        .enumerate()
        .filter(|(_, w)| w.is_taskbar)
        .map(|(i, _)| i)
        .collect();
    taskbar_indices.sort_by(|&a, &b| {
        let wa = &ctx.items[a];
        let wb = &ctx.items[b];
        let a_primary = wa.class_name == "Shell_TrayWnd";
        let b_primary = wb.class_name == "Shell_TrayWnd";
        b_primary
            .cmp(&a_primary)
            .then_with(|| wa.bounds.x.partial_cmp(&wb.bounds.x).unwrap_or(std::cmp::Ordering::Equal))
    });
    for (rank, idx) in taskbar_indices.into_iter().enumerate() {
        ctx.items[idx].taskbar_label = Some(if rank == 0 {
            "Taskbar".to_string()
        } else {
            format!("Taskbar {}", rank + 1)
        });
    }

    ctx.items
}

pub(super) fn is_process_elevated(pid: Option<u32>) -> bool {
    let proc_handle = match pid {
        Some(p) => {
            let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, p) })
            else {
                return false;
            };
            Some(h)
        }
        None => None,
    };
    let target = proc_handle.unwrap_or_else(|| unsafe { GetCurrentProcess() });
    let mut token = windows::Win32::Foundation::HANDLE::default();
    let ok = unsafe { OpenProcessToken(target, TOKEN_QUERY, &mut token) }.is_ok();
    let mut elevated = false;
    if ok {
        let mut info = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        if unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut info as *mut TOKEN_ELEVATION).cast::<c_void>()),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
        }
        .is_ok()
        {
            elevated = info.TokenIsElevated != 0;
        }
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(token);
        }
    }
    if let Some(h) = proc_handle {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(h);
        }
    }
    elevated
}

pub(super) fn assert_input_allowed_for_pid(pid: u32) -> Result<(), DesktopError> {
    if is_process_elevated(Some(pid)) && !is_process_elevated(None) {
        return Err(DesktopError::perm_denied(format!(
            "Target process (PID {pid}) is running elevated (Administrator) while Waystone is not elevated; Windows UIPI blocks input."
        )));
    }
    Ok(())
}

pub(super) fn assert_window_responds(hwnd: HWND, label: &str) -> Result<(), DesktopError> {
    if unsafe { IsHungAppWindow(hwnd) }.as_bool() {
        return Err(DesktopError::app_unresponsive(format!(
            "Window `{label}` is not responding"
        )));
    }
    Ok(())
}

pub(super) fn match_app_tier(w: &RawWindow, query: &str) -> Option<u8> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    if let Some(ref tb) = w.taskbar_label {
        if tb.eq_ignore_ascii_case(q) {
            return Some(4);
        }
    }
    if let Ok(pid) = q.parse::<u32>() {
        if w.pid == pid {
            return Some(4);
        }
    }
    let ql = q.to_ascii_lowercase();
    if w.exe_stem.to_ascii_lowercase() == ql || w.exe_name.to_ascii_lowercase() == ql {
        return Some(3);
    }
    if w.title.eq_ignore_ascii_case(q) {
        return Some(2);
    }
    // Require at least one alphanumeric character for substring matching so
    // punctuation-only queries (e.g. `"-"`, `"/"`) do not spuriously match.
    if !ql.chars().any(|c| c.is_alphanumeric()) {
        return None;
    }
    if w.exe_stem.to_ascii_lowercase().contains(&ql) {
        return Some(1);
    }
    if w.title.to_ascii_lowercase().contains(&ql) {
        return Some(0);
    }
    None
}

pub(super) fn rank_matched_window(w: &RawWindow, tier: u8) -> (u8, u8, u8, u8, i64) {
    let fg = u8::from(w.is_focused);
    let top = u8::from(w.owner.0.is_null() && !w.is_minimized);
    let titled = u8::from(!w.title.trim().is_empty());
    let area = (w.bounds.width.max(0.0) * w.bounds.height.max(0.0)) as i64;
    (tier, fg, top, titled, area)
}

pub(super) fn resolve_target_window_in(
    all: Vec<RawWindow>,
    query: &str,
    window_id: Option<i64>,
) -> Result<RawWindow, DesktopError> {
    let q = query.trim();
    if let Some(wid) = window_id {
        if let Some(found) = all.iter().find(|w| hwnd_to_i64(w.hwnd) == wid).cloned() {
            if q.is_empty() || match_app_tier(&found, q).is_some() {
                return Ok(found);
            }
            let explicit_other_pid = q.parse::<u32>().ok().is_some_and(|p| p != found.pid);
            let explicit_other_exe = all.iter().any(|w| {
                hwnd_to_i64(w.hwnd) != wid
                    && w.pid != found.pid
                    && match_app_tier(w, q).is_some_and(|t| t >= 3)
            });
            if explicit_other_pid || explicit_other_exe {
                return Err(DesktopError::stale(format!(
                    "Window ID {wid} belongs to `{}` (\"{}\"), not `{}`",
                    found.exe_stem,
                    found.title,
                    crate::model::sanitize_error_token(q)
                )));
            }
            return Ok(found);
        }
        let label = if q.is_empty() {
            wid.to_string()
        } else {
            crate::model::sanitize_error_token(q)
        };
        return Err(DesktopError::stale(format!(
            "Window ID {wid} is no longer open or does not belong to `{label}`. Call `list_apps` or `list_windows` to get valid window IDs."
        )));
    }

    let matching: Vec<(u8, RawWindow)> = all
        .into_iter()
        .filter_map(|w| match_app_tier(&w, q).map(|tier| (tier, w)))
        .collect();
    if matching.is_empty() {
        let ql = q.to_ascii_lowercase();
        let screen_hint = if ql == "screen" || ql == "desktop" || ql.starts_with("display-") {
            " To capture a display monitor or the full virtual desktop, call `capture_screen`."
        } else {
            ""
        };
        return Err(DesktopError::app_not_found(format!(
            "No running visible window matched `{}`. Call `list_apps` to see running desktop apps.{screen_hint}",
            crate::model::sanitize_error_token(query)
        )));
    }

    // Prefer higher match tier (PID/Taskbar > exact exe > exact title > exe substr > title substr),
    // then focused window, non-owned non-minimized top-level, non-empty title, and largest area.
    let (_, best) = matching
        .into_iter()
        .max_by(|(ta, a), (tb, b)| rank_matched_window(a, *ta).cmp(&rank_matched_window(b, *tb)))
        .unwrap();
    Ok(best)
}

pub(super) fn inspect_single_hwnd(hwnd: HWND) -> Option<RawWindow> {
    ensure_per_monitor_dpi_aware();
    if unsafe { !IsWindow(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() } || is_window_cloaked(hwnd) {
        return None;
    }
    let class_name = get_class_name_str(hwnd);
    let is_taskbar = class_name == "Shell_TrayWnd" || class_name == "Shell_SecondaryTrayWnd";
    let bounds = get_hwnd_rect(hwnd)?;
    if !is_taskbar && !bounds.is_non_empty() {
        return None;
    }
    let title = get_window_text_str(hwnd);
    let mut raw_pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut raw_pid)) };
    let (raw_exe_name, raw_exe_stem, raw_st, raw_elev) = get_process_meta(raw_pid);
    let (pid, uia_hwnd) = resolve_uwp_core_window(hwnd, raw_pid, &raw_exe_name, &class_name);
    let (exe_name, exe_stem, process_start_time, is_elevated) = if pid == raw_pid {
        (raw_exe_name, raw_exe_stem, raw_st, raw_elev)
    } else {
        get_process_meta(pid)
    };
    let owner = unsafe { GetWindow(hwnd, GW_OWNER) }.unwrap_or_default();
    let is_minimized = unsafe { IsIconic(hwnd).as_bool() };
    let is_maximized = unsafe { IsZoomed(hwnd).as_bool() };
    let is_focused = hwnd == unsafe { GetForegroundWindow() };
    let displays = enum_displays_raw();
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let (display_id, mut scale_factor) = displays
        .iter()
        .find(|(m, _)| *m == hmon.0 as isize)
        .map(|(_, d)| (Some(d.id.clone()), Some(d.scale_factor)))
        .unwrap_or((None, None));
    if scale_factor.is_none() && !hmon.0.is_null() {
        let mut dpi_x: u32 = 0;
        let mut dpi_y: u32 = 0;
        if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
            && dpi_x > 0
        {
            scale_factor = Some((dpi_x as f64) / 96.0);
        }
    }
    if scale_factor.is_none() {
        let win_dpi = unsafe { GetDpiForWindow(hwnd) };
        scale_factor = (win_dpi > 0).then_some((win_dpi as f64) / 96.0);
    }
    Some(RawWindow {
        hwnd,
        uia_hwnd,
        pid,
        process_start_time,
        title,
        class_name,
        exe_name,
        exe_stem,
        bounds,
        is_focused,
        is_minimized,
        is_maximized,
        owner,
        is_taskbar,
        taskbar_label: is_taskbar.then(|| "Taskbar".to_string()),
        is_elevated,
        display_id,
        scale_factor,
    })
}

pub(super) fn enum_process_popups(target_pid: u32, main_hwnd: HWND) -> Vec<(HWND, String)> {
    struct PopupCtx {
        target_pid: u32,
        main_hwnd: HWND,
        out: Vec<(HWND, String)>,
    }
    unsafe extern "system" fn proc_fn(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut PopupCtx);
        if hwnd == ctx.main_hwnd || !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != ctx.target_pid {
            return BOOL(1);
        }
        if is_window_cloaked(hwnd) {
            return BOOL(1);
        }
        let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
        let cls = get_class_name_str(hwnd);
        if owner == ctx.main_hwnd || cls == "#32768" {
            ctx.out.push((hwnd, get_window_text_str(hwnd)));
        }
        BOOL(1)
    }
    let mut ctx = PopupCtx {
        target_pid,
        main_hwnd,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(proc_fn), LPARAM(&mut ctx as *mut PopupCtx as isize));
    }
    ctx.out
}

pub(super) fn resolve_target_window(query: &str, window_id: Option<i64>) -> Result<RawWindow, DesktopError> {
    if let Some(wid) = window_id {
        if let Some(win) = inspect_single_hwnd(i64_to_hwnd(wid)) {
            let q = query.trim();
            if q.is_empty() || match_app_tier(&win, q).is_some() {
                return Ok(win);
            }
            if q.parse::<u32>().ok().is_some_and(|p| p != win.pid) {
                return Err(DesktopError::stale(format!(
                    "Window ID {wid} belongs to `{}` (\"{}\"), not `{}`",
                    win.exe_stem,
                    win.title,
                    crate::model::sanitize_error_token(q)
                )));
            }
            // Fall through to full enumeration so explicit other-app names are rejected
            // while stale window titles on the same HWND still resolve.
        }
    }
    let all = enum_visible_windows();
    resolve_target_window_in(all, query, window_id)
}

/// Lightweight window liveness check that does not walk UIA or mutate `SessionStore`.
pub fn check_window_alive(app: &str, window_id: i64) -> Result<(), DesktopError> {
    let win = resolve_target_window(app, Some(window_id))?;
    assert_window_responds(win.hwnd, app)
}

pub(super) fn is_normal_app_window(w: &RawWindow) -> bool {
    if w.is_taskbar || w.class_name == "WorkerW" {
        return false;
    }
    if w.title.trim().is_empty() && w.owner.0.is_null() && !w.is_focused {
        return false;
    }
    if w.title.trim().is_empty() && w.bounds.width <= 32.0 && w.bounds.height <= 32.0 {
        return false;
    }
    true
}

pub fn list_apps() -> Result<Vec<AppInfo>, DesktopError> {
    let windows = enum_visible_windows();
    let mut by_key: BTreeMap<String, AppInfo> = BTreeMap::new();

    for w in windows {
        if w.is_taskbar {
            let name = w.taskbar_label.clone().unwrap_or_else(|| "Taskbar".into());
            by_key.insert(
                format!("taskbar:{name}"),
                AppInfo {
                    name,
                    pid: w.pid,
                    executable: w.exe_name,
                    window_count: 1,
                    is_foreground: w.is_focused,
                    is_taskbar: true,
                    is_elevated: w.is_elevated,
                    bounds: Some(w.bounds),
                },
            );
            continue;
        }
        if !is_normal_app_window(&w) {
            continue;
        }
        let name = if !w.exe_stem.is_empty() {
            w.exe_stem.clone()
        } else if !w.title.is_empty() {
            w.title.clone()
        } else {
            format!("PID {}", w.pid)
        };
        let key = format!("{}:{}", name.to_ascii_lowercase(), w.pid);
        let entry = by_key.entry(key).or_insert_with(|| AppInfo {
            name,
            pid: w.pid,
            executable: w.exe_name.clone(),
            window_count: 0,
            is_foreground: false,
            is_taskbar: false,
            is_elevated: w.is_elevated,
            bounds: Some(w.bounds),
        });
        entry.window_count += 1;
        if w.is_focused {
            entry.is_foreground = true;
        }
        if w.is_elevated {
            entry.is_elevated = true;
        }
    }

    let mut apps: Vec<AppInfo> = by_key.into_values().collect();
    apps.sort_by(|a, b| {
        b.is_foreground
            .cmp(&a.is_foreground)
            .then_with(|| a.is_taskbar.cmp(&b.is_taskbar))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(apps)
}

pub(super) fn resolve_display_id<'a>(displays: &'a [DisplayInfo], query: &str) -> Option<&'a str> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    if q.eq_ignore_ascii_case("primary") {
        return displays
            .iter()
            .find(|d| d.is_primary)
            .map(|d| d.id.as_str());
    }
    displays
        .iter()
        .find(|d| {
            d.id.eq_ignore_ascii_case(q)
                || d.index.to_string() == q
                || d.name.eq_ignore_ascii_case(q)
        })
        .map(|d| d.id.as_str())
}

pub(super) fn filter_list_windows(
    all: Vec<RawWindow>,
    app: &str,
    display: Option<&str>,
    displays: &[DisplayInfo],
) -> Vec<WindowInfo> {
    let mut matched: Vec<(u8, RawWindow)> = all
        .into_iter()
        .filter_map(|w| match_app_tier(&w, app).map(|tier| (tier, w)))
        .collect();
    if matched.is_empty() {
        return Vec::new();
    }
    let max_tier = matched.iter().map(|(t, _)| *t).max().unwrap_or(0);
    if max_tier >= 1 {
        let top_pids: Vec<u32> = matched
            .iter()
            .filter(|(t, _)| *t == max_tier)
            .map(|(_, w)| w.pid)
            .collect();
        matched.retain(|(_, w)| top_pids.contains(&w.pid));
    }
    let is_taskbar_query = matched.iter().any(|(_, w)| {
        w.taskbar_label
            .as_ref()
            .is_some_and(|tb| tb.eq_ignore_ascii_case(app.trim()))
    });
    if !is_taskbar_query {
        matched.retain(|(_, w)| is_normal_app_window(w));
    } else {
        matched.retain(|(_, w)| w.is_taskbar);
    }
    if let Some(d_raw) = display.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(target_did) = resolve_display_id(displays, d_raw) else {
            return Vec::new();
        };
        matched.retain(|(_, w)| w.display_id.as_deref() == Some(target_did));
    }
    matched.sort_by_key(|(ta, a)| std::cmp::Reverse(rank_matched_window(a, *ta)));
    matched
        .into_iter()
        .map(|(_, w)| WindowInfo {
            window_id: hwnd_to_i64(w.hwnd),
            pid: w.pid,
            title: if w.is_taskbar {
                w.taskbar_label.unwrap_or_else(|| "Taskbar".into())
            } else {
                w.title
            },
            class_name: w.class_name,
            bounds: w.bounds,
            is_focused: w.is_focused,
            is_minimized: w.is_minimized,
            is_maximized: w.is_maximized,
            is_popup: !w.owner.0.is_null(),
            is_elevated: w.is_elevated,
            display_id: w.display_id,
            scale_factor: w.scale_factor,
        })
        .collect()
}

pub(super) fn list_windows_in(
    all: Vec<RawWindow>,
    app: &str,
    display: Option<&str>,
    displays: &[DisplayInfo],
) -> Result<Vec<WindowInfo>, DesktopError> {
    let target_did = if let Some(d_raw) = display.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(did) = resolve_display_id(displays, d_raw) else {
            let avail: Vec<&str> = displays.iter().map(|d| d.id.as_str()).collect();
            return Err(DesktopError::invalid_args(format!(
                "Unknown display `{}`. Available displays: {}",
                crate::model::sanitize_error_token(d_raw),
                avail.join(", ")
            )));
        };
        Some(did.to_string())
    } else {
        None
    };

    let app_wins = filter_list_windows(all, app, None, displays);
    if app_wins.is_empty() {
        return Err(DesktopError::app_not_found(format!(
            "No visible windows found for `{}`",
            crate::model::sanitize_error_token(app)
        )));
    }
    if let Some(did) = target_did {
        Ok(app_wins
            .into_iter()
            .filter(|w| w.display_id.as_deref() == Some(did.as_str()))
            .collect())
    } else {
        Ok(app_wins)
    }
}

pub fn list_windows(app: &str, display: Option<&str>) -> Result<Vec<WindowInfo>, DesktopError> {
    let all = enum_visible_windows();
    let displays: Vec<DisplayInfo> = enum_displays_raw().into_iter().map(|(_, d)| d).collect();
    list_windows_in(all, app, display, &displays)
}

