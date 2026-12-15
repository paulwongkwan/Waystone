use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{BSTR, VARIANT};
use windows::Win32::Foundation::{
    BOOL, FILETIME, HWND, LPARAM, LRESULT, POINT, RECT, RPC_E_CHANGED_MODE, SIZE, S_FALSE, S_OK,
    WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetDC, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ReleaseDC, ScreenToClient,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, SRCCOPY,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, GetProcessTimes, OpenProcess,
    OpenProcessToken, QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, IUIAutomation,
    IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationRangeValuePattern, IUIAutomationScrollPattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTextPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
    ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, TreeScope, TreeScope_Children,
    TreeScope_Descendants, TreeScope_Element, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HasKeyboardFocusPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId, UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsLegacyIAccessiblePatternAvailablePropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId, UIA_IsRangeValuePatternAvailablePropertyId,
    UIA_IsScrollPatternAvailablePropertyId, UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId, UIA_IsValuePatternAvailablePropertyId,
    UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId,
    UIA_ProcessIdPropertyId, UIA_RangeValuePatternId, UIA_RuntimeIdPropertyId,
    UIA_ScrollPatternId, UIA_SelectionItemPatternId, UIA_TextPatternId, UIA_TogglePatternId,
    UIA_ToggleToggleStatePropertyId, UIA_ValuePatternId, UIA_ValueValuePropertyId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, SendInput, VkKeyScanExW, INPUT, INPUT_0, INPUT_KEYBOARD,
    INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
    VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, CallNextHookEx, ChildWindowFromPointEx,
    CreateWindowExW, DestroyWindow, DispatchMessageW, EnumChildWindows,
    EnumWindows, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo,
    GetMessageW, GetSystemMetrics, GetWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, PeekMessageW, PostMessageW, PostThreadMessageW,
    SendMessageTimeoutW, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos,
    SetWindowsHookExW, ShowWindow, SwitchToThisWindow, TranslateMessage, UnhookWindowsHookEx,
    UpdateLayeredWindow, WindowFromPoint, ASFW_ANY, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, GA_ROOT,
    GUITHREADINFO, GW_OWNER, HC_ACTION, HWND_NOTOPMOST, HWND_TOPMOST, KBDLLHOOKSTRUCT, MSG,
    MSLLHOOKSTRUCT, PM_NOREMOVE, PW_RENDERFULLCONTENT, SMTO_ABORTIFHUNG, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WDA_EXCLUDEFROMCAPTURE, WHEEL_DELTA, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_CHAR,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::backend::{
    AnnotateAction, AnnotateParams, ClickParams, DesktopConfig, DragParams, FocusWindowParams,
    GetStateParams, HoverParams, PressKeyParams, QueryParams, QueryResult, ScrollParams,
    SecondaryActionParams, SetValueParams, TypeTextParams,
};
use crate::image_enc::{
    capture_slice_to_encoded_image, capture_to_encoded_image, patch_cell_matches, ImageFormat,
};
use crate::keys::{parse_key_spec, to_windows_vk, KeyCode, Modifier};
use crate::model::{
    compute_ax_delta_summary, compute_logical_element_id, format_element_line, hash_tree_text,
    is_interactive_or_stateful, is_prunable_wrapper, is_redundant_child_text, limit_text,
    name_digest, redact_secrets_in_text, ActionReceipt, AppInfo, AppSnapshot, CoordSpace,
    DeliveryStatus, DesktopError, DisplayInfo, DisplayLayout, ElementRecord, ImageMeta, Rect,
    TextLimit, WindowInfo,
};
use crate::overlay_render::ResolvedAnnotation;
use crate::safety::{self, ArbiterDecision, InputArbiter, UserEvent, UserEventKind, EVENT_TAG};
use crate::session::{resolve_point_to_screen, CachedAppState, SessionStore};

const MAX_UIA_RAW_NODES: usize = 3000;

fn ensure_per_monitor_dpi_aware() {
    static DPI_INIT: Once = Once::new();
    DPI_INIT.call_once(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, DesktopError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(DesktopError::state_unavailable(format!(
                "Failed to initialize Windows COM (0x{:08X})",
                hr.0
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct ScreenDcGuard(HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { ReleaseDC(None, self.0) };
        }
    }
}

struct MemDcGuard(HDC);
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct GdiObjGuard(HGDIOBJ);
impl Drop for GdiObjGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

#[derive(Debug, Clone)]
struct RawWindow {
    hwnd: HWND,
    uia_hwnd: HWND,
    pid: u32,
    process_start_time: Option<u64>,
    title: String,
    class_name: String,
    exe_name: String,
    exe_stem: String,
    bounds: Rect,
    is_focused: bool,
    is_minimized: bool,
    is_maximized: bool,
    owner: HWND,
    is_taskbar: bool,
    taskbar_label: Option<String>,
    display_id: Option<String>,
    scale_factor: Option<f64>,
}

fn hwnd_to_i64(hwnd: HWND) -> i64 {
    hwnd.0 as isize as i64
}

fn i64_to_hwnd(id: i64) -> HWND {
    HWND(id as isize as *mut c_void)
}

fn get_window_text_str(hwnd: HWND) -> String {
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

fn get_class_name_str(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

fn get_process_meta(pid: u32) -> (String, String, Option<u64>) {
    if pid == 0 {
        return (String::new(), String::new(), None);
    }
    let Ok(proc_handle) = (unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid)
    }) else {
        return (String::new(), String::new(), None);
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
        return (String::new(), String::new(), start_time);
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
    (file_name, stem, start_time)
}

fn resolve_uwp_core_window(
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

fn is_window_cloaked(hwnd: HWND) -> bool {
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

fn get_hwnd_rect(hwnd: HWND) -> Option<Rect> {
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

fn rect_from_win32(r: RECT) -> Rect {
    Rect {
        x: r.left as f64,
        y: r.top as f64,
        width: (r.right - r.left) as f64,
        height: (r.bottom - r.top) as f64,
    }
}

fn enum_displays_raw() -> Vec<(isize, DisplayInfo)> {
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

fn enum_visible_windows() -> Vec<RawWindow> {
    ensure_per_monitor_dpi_aware();
    let displays = enum_displays_raw();
    struct EnumCtx {
        fg: HWND,
        displays: Vec<(isize, DisplayInfo)>,
        pid_cache: HashMap<u32, (String, String, Option<u64>)>,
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
        let (raw_exe_name, _, raw_st) = ctx
            .pid_cache
            .entry(raw_pid)
            .or_insert_with(|| get_process_meta(raw_pid))
            .clone();
        let (pid, uia_hwnd) = resolve_uwp_core_window(hwnd, raw_pid, &raw_exe_name, &class_name);
        let (exe_name, exe_stem, process_start_time) = if pid == raw_pid {
            let entry = ctx.pid_cache.get(&raw_pid).unwrap();
            (entry.0.clone(), entry.1.clone(), raw_st)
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
        let win_dpi = GetDpiForWindow(hwnd);
        if win_dpi > 0 {
            scale_factor = Some((win_dpi as f64) / 96.0);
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

fn is_process_elevated(pid: Option<u32>) -> bool {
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

fn assert_input_allowed_for_pid(pid: u32) -> Result<(), DesktopError> {
    if is_process_elevated(Some(pid)) && !is_process_elevated(None) {
        return Err(DesktopError::perm_denied(format!(
            "Target process (PID {pid}) is running elevated (Administrator) while Waystone is not elevated; Windows UIPI blocks input."
        )));
    }
    Ok(())
}

fn assert_window_responds(hwnd: HWND, label: &str) -> Result<(), DesktopError> {
    if unsafe { IsHungAppWindow(hwnd) }.as_bool() {
        return Err(DesktopError::app_unresponsive(format!(
            "Window `{label}` is not responding"
        )));
    }
    Ok(())
}

fn match_app_tier(w: &RawWindow, query: &str) -> Option<u8> {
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
    if w.exe_stem.to_ascii_lowercase().contains(&ql) {
        return Some(1);
    }
    if w.title.to_ascii_lowercase().contains(&ql) {
        return Some(0);
    }
    None
}

fn rank_matched_window(w: &RawWindow, tier: u8) -> (u8, u8, u8, u8, i64) {
    let fg = u8::from(w.is_focused);
    let top = u8::from(w.owner.0.is_null() && !w.is_minimized);
    let titled = u8::from(!w.title.trim().is_empty());
    let area = (w.bounds.width.max(0.0) * w.bounds.height.max(0.0)) as i64;
    (tier, fg, top, titled, area)
}

fn resolve_target_window_in(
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
                    "Window ID {wid} belongs to `{}` (\"{}\"), not `{q}`",
                    found.exe_stem, found.title
                )));
            }
            return Ok(found);
        }
        let label = if q.is_empty() {
            wid.to_string()
        } else {
            q.to_string()
        };
        return Err(DesktopError::stale(format!(
            "Window ID {wid} is no longer open or does not belong to `{label}`"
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
            "No running visible window matched `{query}`. Call `list_apps` to see running desktop apps.{screen_hint}"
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

fn inspect_single_hwnd(hwnd: HWND) -> Option<RawWindow> {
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
    let (raw_exe_name, raw_exe_stem, raw_st) = get_process_meta(raw_pid);
    let (pid, uia_hwnd) = resolve_uwp_core_window(hwnd, raw_pid, &raw_exe_name, &class_name);
    let (exe_name, exe_stem, process_start_time) = if pid == raw_pid {
        (raw_exe_name, raw_exe_stem, raw_st)
    } else {
        get_process_meta(pid)
    };
    let owner = unsafe { GetWindow(hwnd, GW_OWNER) }.unwrap_or_default();
    let is_minimized = unsafe { IsIconic(hwnd).as_bool() };
    let is_maximized = unsafe { IsZoomed(hwnd).as_bool() };
    let is_focused = hwnd == unsafe { GetForegroundWindow() };
    let win_dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale_factor = (win_dpi > 0).then(|| (win_dpi as f64) / 96.0);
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
        display_id: None,
        scale_factor,
    })
}

fn enum_process_popups(target_pid: u32, main_hwnd: HWND) -> Vec<(HWND, String)> {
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

fn resolve_target_window(query: &str, window_id: Option<i64>) -> Result<RawWindow, DesktopError> {
    if let Some(wid) = window_id {
        if let Some(win) = inspect_single_hwnd(i64_to_hwnd(wid)) {
            return Ok(win);
        }
    }
    let all = enum_visible_windows();
    resolve_target_window_in(all, query, window_id)
}

fn is_normal_app_window(w: &RawWindow) -> bool {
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
            bounds: Some(w.bounds),
        });
        entry.window_count += 1;
        if w.is_focused {
            entry.is_foreground = true;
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

fn resolve_display_id<'a>(displays: &'a [DisplayInfo], query: &str) -> Option<&'a str> {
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

fn filter_list_windows(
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
            display_id: w.display_id,
            scale_factor: w.scale_factor,
        })
        .collect()
}

fn list_windows_in(
    all: Vec<RawWindow>,
    app: &str,
    display: Option<&str>,
    displays: &[DisplayInfo],
) -> Result<Vec<WindowInfo>, DesktopError> {
    let target_did = if let Some(d_raw) = display.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(did) = resolve_display_id(displays, d_raw) else {
            let avail: Vec<&str> = displays.iter().map(|d| d.id.as_str()).collect();
            return Err(DesktopError::invalid_args(format!(
                "Unknown display `{d_raw}`. Available displays: {}",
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
            "No visible windows found for `{app}`"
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

pub fn capture_screen(
    params: &crate::backend::CaptureScreenParams,
) -> Result<crate::backend::ScreenCapture, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let layout = list_displays()?;
    let target_display = params
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (display_id, bounds, scale_factor) = match target_display {
        None => ("all".to_string(), layout.virtual_bounds, 1.0),
        Some(d) if matches!(d.to_ascii_lowercase().as_str(), "all" | "virtual" | "desktop") => {
            ("all".to_string(), layout.virtual_bounds, 1.0)
        }
        Some(d) => {
            let Some(did) = resolve_display_id(&layout.displays, d) else {
                let avail: Vec<&str> = layout.displays.iter().map(|di| di.id.as_str()).collect();
                return Err(DesktopError::invalid_args(format!(
                    "Unknown display `{d}`. Available displays: {}, or omit / pass \"all\" for full virtual desktop.",
                    avail.join(", ")
                )));
            };
            let info = layout
                .displays
                .iter()
                .find(|di| di.id == did)
                .unwrap();
            (info.id.clone(), info.bounds, info.scale_factor)
        }
    };

    let cap_x = bounds.x.round() as i32;
    let cap_y = bounds.y.round() as i32;
    let cap_w = (bounds.width.round() as i32).clamp(1, 16384) as u32;
    let cap_h = (bounds.height.round() as i32).clamp(1, 16384) as u32;

    let (screenshot_base64, image_meta) = if let Some(ref priv_app) = params.private_app {
        let bgra = capture_private_windows_bgra(priv_app, cap_x, cap_y, cap_w, cap_h)?;
        capture_to_encoded_image(
            bgra,
            cap_w,
            cap_h,
            params.max_image_edge,
            params.image_format,
            params.max_image_bytes,
            params.region,
        )
    } else {
        let (blt_x, blt_y, blt_w, blt_h, reg_off_x, reg_off_y, is_reg) =
            if let Some(reg) = params.region {
                let rx = (reg.x.floor() as i64).clamp(0, cap_w as i64) as u32;
                let ry = (reg.y.floor() as i64).clamp(0, cap_h as i64) as u32;
                let rx2 = ((reg.x + reg.width).ceil() as i64).clamp(0, cap_w as i64) as u32;
                let ry2 = ((reg.y + reg.height).ceil() as i64).clamp(0, cap_h as i64) as u32;
                let cw = rx2.saturating_sub(rx);
                let ch = ry2.saturating_sub(ry);
                if cw < 24 || ch < 24 {
                    return Err(DesktopError::invalid_args(format!(
                        "Requested crop region is too small or outside display ({cw}x{ch})"
                    )));
                }
                (cap_x + rx as i32, cap_y + ry as i32, cw, ch, rx as f64, ry as f64, true)
            } else {
                (cap_x, cap_y, cap_w, cap_h, 0.0, 0.0, false)
            };

        let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
        if screen_dc.0.is_invalid() {
            return Err(DesktopError::state_unavailable("GetDC(NULL) failed"));
        }
        let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
        if mem_dc.0.is_invalid() {
            return Err(DesktopError::state_unavailable("CreateCompatibleDC failed"));
        }
        let (hbmp, bits_ptr) =
            create_top_down_dib(mem_dc.0, blt_w, blt_h).map_err(DesktopError::state_unavailable)?;
        let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
        let old_obj = unsafe { SelectObject(mem_dc.0, HGDIOBJ(hbmp.0)) };
        let blt_ok = unsafe {
            BitBlt(
                mem_dc.0,
                0,
                0,
                blt_w as i32,
                blt_h as i32,
                screen_dc.0,
                blt_x,
                blt_y,
                SRCCOPY,
            )
        };
        if blt_ok.is_err() {
            unsafe { SelectObject(mem_dc.0, old_obj) };
            return Err(DesktopError::state_unavailable(
                "BitBlt desktop capture failed (workstation may be locked or on the secure desktop)",
            ));
        }
        let byte_len = (blt_w as usize) * (blt_h as usize) * 4;
        let slice = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
        let enc_res = capture_slice_to_encoded_image(
            slice,
            blt_w,
            blt_h,
            params.max_image_edge,
            params.image_format,
            params.max_image_bytes,
            None,
            true,
        );
        unsafe { SelectObject(mem_dc.0, old_obj) };
        enc_res.map(|(b64, mut meta)| {
            if is_reg {
                meta.offset_x += reg_off_x;
                meta.offset_y += reg_off_y;
                meta.is_region = true;
            }
            (b64, meta)
        })
    }
    .map_err(|e| {
        if params.region.is_some() {
            DesktopError::invalid_args(e.to_string())
        } else {
            DesktopError::state_unavailable(e.to_string())
        }
    })?;

    let unchanged = params.only_if_changed
        && params
            .since_image_hash
            .as_deref()
            .is_some_and(|h| !h.is_empty() && h == image_meta.image_hash);

    Ok(crate::backend::ScreenCapture {
        display_id,
        bounds,
        scale_factor,
        displays: layout.displays,
        image_meta,
        screenshot_base64: if unchanged { String::new() } else { screenshot_base64 },
        unchanged,
    })
}

fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        50039 => "SemanticZoom",
        50040 => "AppBar",
        _ => "Unknown",
    }
}

struct TlsUiaEntry {
    uia: IUIAutomation,
    children_req: IUIAutomationCacheRequest,
    subtree_req: IUIAutomationCacheRequest,
    _com: ComGuard,
}

thread_local! {
    static TLS_UIA: RefCell<Option<TlsUiaEntry>> = const { RefCell::new(None) };
}

fn build_uia_cache_request(
    uia: &IUIAutomation,
    scope: TreeScope,
) -> Result<IUIAutomationCacheRequest, DesktopError> {
    let req = unsafe { uia.CreateCacheRequest() }.map_err(|e| {
        DesktopError::state_unavailable(format!("CreateCacheRequest failed: {e}"))
    })?;
    unsafe {
        let _ = req.SetTreeScope(scope);
        if let Ok(cond) = uia.ControlViewCondition() {
            let _ = req.SetTreeFilter(&cond);
        }
        for prop in [
            UIA_NamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_AutomationIdPropertyId,
            UIA_ClassNamePropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_IsPasswordPropertyId,
            UIA_HasKeyboardFocusPropertyId,
            UIA_NativeWindowHandlePropertyId,
            UIA_ProcessIdPropertyId,
            UIA_RuntimeIdPropertyId,
            UIA_ValueValuePropertyId,
            UIA_ToggleToggleStatePropertyId,
            UIA_IsInvokePatternAvailablePropertyId,
            UIA_IsValuePatternAvailablePropertyId,
            UIA_IsTogglePatternAvailablePropertyId,
            UIA_IsSelectionItemPatternAvailablePropertyId,
            UIA_IsExpandCollapsePatternAvailablePropertyId,
            UIA_IsScrollPatternAvailablePropertyId,
            UIA_IsRangeValuePatternAvailablePropertyId,
            UIA_IsLegacyIAccessiblePatternAvailablePropertyId,
        ] {
            let _ = req.AddProperty(prop);
        }
    }
    Ok(req)
}

fn get_or_init_tls_uia() -> Result<(IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCacheRequest), DesktopError> {
    TLS_UIA.with(|cell| {
        if let Some(ref cached) = *cell.borrow() {
            return Ok((
                cached.uia.clone(),
                cached.children_req.clone(),
                cached.subtree_req.clone(),
            ));
        }
        let com = ComGuard::init()?;
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(|e| {
                DesktopError::state_unavailable(format!("CoCreateInstance(CUIAutomation) failed: {e}"))
            })?;
        let children_req =
            build_uia_cache_request(&uia, TreeScope(TreeScope_Element.0 | TreeScope_Children.0))?;
        let subtree_req = build_uia_cache_request(&uia, TreeScope_Subtree)?;
        let res = (uia.clone(), children_req.clone(), subtree_req.clone());
        *cell.borrow_mut() = Some(TlsUiaEntry {
            uia,
            children_req,
            subtree_req,
            _com: com,
        });
        Ok(res)
    })
}

fn create_uia_and_cache() -> Result<(IUIAutomation, IUIAutomationCacheRequest), DesktopError> {
    let (uia, children_req, _) = get_or_init_tls_uia()?;
    Ok((uia, children_req))
}

fn create_uia_and_subtree_cache() -> Result<(IUIAutomation, IUIAutomationCacheRequest), DesktopError> {
    let (uia, _, subtree_req) = get_or_init_tls_uia()?;
    Ok((uia, subtree_req))
}

fn variant_bool(v: &VARIANT) -> bool {
    bool::try_from(v).unwrap_or(false)
}

fn read_cached_rect(el: &IUIAutomationElement) -> Option<Rect> {
    let r = unsafe { el.CachedBoundingRectangle() }.ok()?;
    let w = (r.right - r.left) as f64;
    let h = (r.bottom - r.top) as f64;
    if w > 0.0 && h > 0.0 {
        Some(Rect {
            x: r.left as f64,
            y: r.top as f64,
            width: w,
            height: h,
        })
    } else {
        None
    }
}

fn read_cached_runtime_id(el: &IUIAutomationElement) -> Vec<i32> {
    let Ok(var) = (unsafe { el.GetCachedPropertyValue(UIA_RuntimeIdPropertyId) }) else {
        return Vec::new();
    };
    // SAFETY: Read VT_I4 | VT_ARRAY SafeArray if present.
    unsafe {
        let raw = var.as_raw();
        let vt = raw.Anonymous.Anonymous.vt;
        if (vt & 0x2000) == 0 {
            return Vec::new();
        }
        let psa = raw.Anonymous.Anonymous.Anonymous.parray;
        if psa.is_null() {
            return Vec::new();
        }
        let psa_com = psa.cast::<windows::Win32::System::Com::SAFEARRAY>();
        let Ok(lbound) = windows::Win32::System::Ole::SafeArrayGetLBound(psa_com, 1) else {
            return Vec::new();
        };
        let Ok(ubound) = windows::Win32::System::Ole::SafeArrayGetUBound(psa_com, 1) else {
            return Vec::new();
        };
        if ubound < lbound {
            return Vec::new();
        }
        let mut out = Vec::with_capacity((ubound - lbound + 1) as usize);
        for i in lbound..=ubound {
            let mut val = 0i32;
            if windows::Win32::System::Ole::SafeArrayGetElement(
                psa_com,
                &i,
                (&mut val as *mut i32).cast::<c_void>(),
            )
            .is_ok()
            {
                out.push(val);
            }
        }
        out
    }
}

fn read_cached_actions(el: &IUIAutomationElement) -> Vec<String> {
    let mut actions = Vec::new();
    let checks = [
        (UIA_IsInvokePatternAvailablePropertyId, "invoke"),
        (UIA_IsTogglePatternAvailablePropertyId, "toggle"),
        (UIA_IsSelectionItemPatternAvailablePropertyId, "select"),
        (UIA_IsExpandCollapsePatternAvailablePropertyId, "expand_collapse"),
        (UIA_IsValuePatternAvailablePropertyId, "set_value"),
        (UIA_IsRangeValuePatternAvailablePropertyId, "range_value"),
        (UIA_IsScrollPatternAvailablePropertyId, "scroll"),
    ];
    for (prop, label) in checks {
        if let Ok(v) = unsafe { el.GetCachedPropertyValue(prop) } {
            if variant_bool(&v) {
                actions.push(label.to_string());
            }
        }
    }
    if !actions.iter().any(|a| matches!(a.as_str(), "invoke" | "toggle" | "select")) {
        if let Ok(v) = unsafe { el.GetCachedPropertyValue(UIA_IsLegacyIAccessiblePatternAvailablePropertyId) } {
            if variant_bool(&v) {
                actions.push("legacy_action".to_string());
            }
        }
    }
    actions
}

fn read_cached_value(el: &IUIAutomationElement, is_password: bool, limit: TextLimit) -> Option<String> {
    if is_password {
        return Some("[REDACTED]".to_string());
    }
    let Ok(v) = (unsafe { el.GetCachedPropertyValue(UIA_ValueValuePropertyId) }) else {
        return None;
    };
    let s = BSTR::try_from(&v).ok()?.to_string();
    if s.is_empty() {
        None
    } else {
        Some(limit_text(&redact_secrets_in_text(&s), limit))
    }
}

fn read_cached_toggle_state(
    el: &IUIAutomationElement,
    actions: &[String],
    role: &str,
) -> Option<String> {
    if !actions.iter().any(|a| a == "toggle") && !matches!(role, "CheckBox" | "RadioButton") {
        return None;
    }
    let Ok(v) = (unsafe { el.GetCachedPropertyValue(UIA_ToggleToggleStatePropertyId) }) else {
        return None;
    };
    let state_num = i32::try_from(&v).ok()?;
    match state_num {
        0 => Some("unchecked".to_string()),
        1 => Some("checked".to_string()),
        2 => Some("indeterminate".to_string()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_uia_tree(
    el: &IUIAutomationElement,
    req: &IUIAutomationCacheRequest,
    use_subtree_cache: bool,
    target_pid: u32,
    under_password: bool,
    interactive_only: bool,
    parent_name: &str,
    window_hwnd: i64,
    window_bounds: Rect,
    depth: usize,
    max_depth: usize,
    max_nodes: usize,
    text_limit: TextLimit,
    visited: &mut usize,
    id_counts: &mut HashMap<String, usize>,
    elements: &mut Vec<ElementRecord>,
    mut lines: Option<&mut Vec<String>>,
    truncated_by_nodes: &mut bool,
    truncated_by_depth: &mut bool,
) {
    if depth > max_depth {
        *truncated_by_depth = true;
        return;
    }
    if elements.len() >= max_nodes || *visited >= MAX_UIA_RAW_NODES {
        *truncated_by_nodes = true;
        return;
    }
    *visited += 1;

    if target_pid != 0 && depth > 0 {
        if let Ok(v) = unsafe { el.GetCachedPropertyValue(UIA_ProcessIdPropertyId) } {
            if let Ok(el_pid) = i32::try_from(&v) {
                if el_pid > 0 && (el_pid as u32) != target_pid {
                    return;
                }
            }
        }
    }

    let is_offscreen = unsafe { el.GetCachedPropertyValue(UIA_IsOffscreenPropertyId) }
        .ok()
        .map(|v| variant_bool(&v))
        .unwrap_or(false);

    let name_raw = unsafe { el.CachedName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let name = limit_text(&redact_secrets_in_text(&name_raw), text_limit);
    let ctrl_id = unsafe { el.CachedControlType() }
        .map(|c| c.0)
        .unwrap_or(0);
    let role = control_type_name(ctrl_id).to_string();
    let automation_id = unsafe { el.CachedAutomationId() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let class_name = unsafe { el.CachedClassName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let is_enabled = unsafe { el.CachedIsEnabled() }
        .map(|b| b.as_bool())
        .unwrap_or(true);
    let is_focused = unsafe { el.CachedHasKeyboardFocus() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    // Fail-closed: if CachedIsPassword fails, treat as password so we never leak secrets.
    let is_password = under_password
        || unsafe { el.CachedIsPassword() }
            .map(|b| b.as_bool())
            .unwrap_or(true);
    let native_hwnd = unsafe { el.CachedNativeWindowHandle() }
        .map(|h| h.0 as isize as i64)
        .unwrap_or(0);
    let bounds = read_cached_rect(el);
    let actions = if is_password {
        Vec::new()
    } else {
        read_cached_actions(el)
    };
    let value = read_cached_value(el, is_password, text_limit);
    let toggle_state = if is_password {
        None
    } else {
        read_cached_toggle_state(el, &actions, &role)
    };
    let runtime_id = read_cached_runtime_id(el);

    let is_container_role = matches!(
        role.as_str(),
        "Window" | "Pane" | "Group" | "Custom" | "Document" | "List" | "Table" | "Tree" | "Tab" | "ScrollBar"
    );
    if is_offscreen && depth > 0 && !is_container_role {
        return;
    }

    let prune = depth > 0
        && (is_offscreen
            || is_prunable_wrapper(&role, &name, value.as_deref(), &actions, is_focused)
            || is_redundant_child_text(
                &role,
                &name,
                value.as_deref(),
                &actions,
                is_focused,
                parent_name,
            )
            || (interactive_only
                && !is_interactive_or_stateful(&role, &actions, value.as_deref(), is_focused)));
    let next_parent_name = if !name.is_empty() {
        name.clone()
    } else {
        parent_name.to_string()
    };

    let child_depth = if prune {
        depth
    } else {
        let index = elements.len() + 1;
        let digest = name_digest(&name);
        let base_key = format!("{role}\0{automation_id}\0{digest}");
        let occ = {
            let c = id_counts.entry(base_key).or_insert(0);
            *c += 1;
            *c
        };
        let element_id = compute_logical_element_id(&role, &automation_id, &digest, occ);
        let rec = ElementRecord {
            index,
            element_id,
            runtime_id,
            automation_id,
            name: name.clone(),
            name_digest: digest,
            role: role.clone(),
            class_name,
            value,
            is_enabled,
            is_focused,
            is_password,
            toggle_state,
            native_hwnd,
            window_hwnd,
            bounds,
            actions,
        };
        if let Some(ref mut out_lines) = lines {
            out_lines.push(format_element_line(depth, &rec, window_bounds));
        }
        elements.push(rec);
        depth + 1
    };

    if is_password || matches!(role.as_str(), "Text" | "Separator" | "Image" | "Thumb") {
        return;
    }

    let children_res = if use_subtree_cache || depth == 0 {
        unsafe { el.GetCachedChildren() }
    } else {
        unsafe { el.BuildUpdatedCache(req) }.and_then(|c| unsafe { c.GetCachedChildren() })
    };

    if let Ok(children) = children_res {
        let count = unsafe { children.Length() }.unwrap_or(0);
        if count > 0 && child_depth > max_depth {
            *truncated_by_depth = true;
            return;
        }
        for i in 0..count {
            if elements.len() >= max_nodes || *visited >= MAX_UIA_RAW_NODES {
                *truncated_by_nodes = true;
                break;
            }
            if let Ok(child) = unsafe { children.GetElement(i) } {
                walk_uia_tree(
                    &child,
                    req,
                    use_subtree_cache,
                    target_pid,
                    is_password,
                    interactive_only,
                    &next_parent_name,
                    window_hwnd,
                    window_bounds,
                    child_depth,
                    max_depth,
                    max_nodes,
                    text_limit,
                    visited,
                    id_counts,
                    elements,
                    lines.as_deref_mut(),
                    truncated_by_nodes,
                    truncated_by_depth,
                );
            }
        }
    }
}

fn read_focus_and_selection(
    uia: &IUIAutomation,
    target_pid: u32,
    limit: TextLimit,
) -> (Option<String>, Option<String>) {
    let Ok(focused) = (unsafe { uia.GetFocusedElement() }) else {
        return (None, None);
    };
    let f_pid = unsafe { focused.CurrentProcessId() }.unwrap_or(0) as u32;
    if f_pid != target_pid {
        return (None, None);
    }
    let is_pw = unsafe { focused.CurrentIsPassword() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    let ctrl = unsafe { focused.CurrentControlType() }
        .map(|c| control_type_name(c.0))
        .unwrap_or("Control");
    let fname = unsafe { focused.CurrentName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let focus_str = if fname.is_empty() {
        Some(ctrl.to_string())
    } else {
        Some(format!("{ctrl} \"{}\"", limit_text(&fname, limit)))
    };

    let selected = if is_pw {
        None
    } else if let Ok(tp) = unsafe { focused.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) } {
        if let Ok(ranges) = unsafe { tp.GetSelection() } {
            let count = unsafe { ranges.Length() }.unwrap_or(0);
            if count > 0 {
                if let Ok(r0) = unsafe { ranges.GetElement(0) } {
                    unsafe { r0.GetText(512) }
                        .ok()
                        .map(|b| limit_text(&b.to_string(), limit))
                        .filter(|s| !s.is_empty())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    (focus_str, selected)
}

fn create_top_down_dib(
    mem_dc: HDC,
    w: u32,
    h: u32,
) -> Result<(windows::Win32::Graphics::Gdi::HBITMAP, *mut c_void), String> {
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w as i32;
    bmi.bmiHeader.biHeight = -(h as i32); // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB.0;

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbmp = unsafe {
        CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
    }
    .map_err(|e| format!("CreateDIBSection failed: {e}"))?;
    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
        }
        return Err("CreateDIBSection returned null pixel pointer".to_string());
    }
    Ok((hbmp, bits_ptr))
}

fn capture_window_print_bgra(hwnd: HWND, w: u32, h: u32) -> Result<Vec<u8>, String> {
    if w < 24 || h < 24 {
        return Err(format!("Window bounds too small ({w}x{h})"));
    }
    let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
    if screen_dc.0.is_invalid() {
        return Err("GetDC(NULL) failed".to_string());
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return Err("CreateCompatibleDC failed".to_string());
    }
    let (hbmp, bits_ptr) = create_top_down_dib(mem_dc.0, w, h)?;
    let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
    let old_obj = unsafe { SelectObject(mem_dc.0, HGDIOBJ(hbmp.0)) };
    let mut pw_ok = unsafe { PrintWindow(hwnd, mem_dc.0, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() };
    let byte_len = (w as usize) * (h as usize) * 4;
    if pw_ok {
        let slice = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
        if slice.iter().all(|&b| b == 0) {
            pw_ok = false;
        }
    }
    if !pw_ok {
        unsafe { SelectObject(mem_dc.0, old_obj) };
        return Err("PrintWindow returned empty/failed".to_string());
    }
    let bgra = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) }.to_vec();
    unsafe { SelectObject(mem_dc.0, old_obj) };
    Ok(bgra)
}

fn capture_private_windows_bgra(
    app_query: &str,
    cap_x: i32,
    cap_y: i32,
    cap_w: u32,
    cap_h: u32,
) -> Result<Vec<u8>, DesktopError> {
    let target = resolve_target_window(app_query, None)?;
    let mut wins: Vec<RawWindow> = enum_visible_windows()
        .into_iter()
        .filter(|w| w.pid == target.pid && !w.is_minimized && w.bounds.is_non_empty())
        .collect();
    if wins.is_empty() {
        return Err(DesktopError::state_unavailable(
            "No visible on-screen windows for private_app capture",
        ));
    }
    // EnumWindows returns top-most first; paint bottom-to-top onto black canvas.
    wins.reverse();
    let mut canvas = vec![0u8; (cap_w as usize) * (cap_h as usize) * 4];
    for px in canvas.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    let mut painted_any = false;
    for w in wins {
        let ww = (w.bounds.width.round() as i32).clamp(1, 8192) as u32;
        let wh = (w.bounds.height.round() as i32).clamp(1, 8192) as u32;
        let Ok(src) = capture_window_print_bgra(w.hwnd, ww, wh) else {
            continue;
        };
        painted_any = true;
        let wx = w.bounds.x.round() as i32;
        let wy = w.bounds.y.round() as i32;
        let x0 = wx.max(cap_x);
        let y0 = wy.max(cap_y);
        let x1 = (wx + ww as i32).min(cap_x + cap_w as i32);
        let y1 = (wy + wh as i32).min(cap_y + cap_h as i32);
        for sy in y0..y1 {
            let dst_y = (sy - cap_y) as usize;
            let src_y = (sy - wy) as usize;
            for sx in x0..x1 {
                let dst_x = (sx - cap_x) as usize;
                let src_x = (sx - wx) as usize;
                let s_off = (src_y * ww as usize + src_x) * 4;
                let d_off = (dst_y * cap_w as usize + dst_x) * 4;
                canvas[d_off] = src[s_off];
                canvas[d_off + 1] = src[s_off + 1];
                canvas[d_off + 2] = src[s_off + 2];
                canvas[d_off + 3] = 255;
            }
        }
    }
    if !painted_any {
        return Err(DesktopError::state_unavailable(
            "Private capture failed: PrintWindow could not render any window of the target app",
        ));
    }
    Ok(canvas)
}

fn sample_live_cell_luma(hwnd: HWND, sx: i32, sy: i32, win_bounds: Rect) -> Option<u8> {
    let cell_w = (win_bounds.width / 16.0).round().clamp(4.0, 64.0) as u32;
    let cell_h = (win_bounds.height / 16.0).round().clamp(4.0, 64.0) as u32;
    let left = sx - (cell_w as i32) / 2;
    let top = sy - (cell_h as i32) / 2;
    let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
    if screen_dc.0.is_invalid() {
        return None;
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return None;
    }
    let (hbmp, bits_ptr) = create_top_down_dib(mem_dc.0, cell_w, cell_h).ok()?;
    let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
    let old_obj = unsafe { SelectObject(mem_dc.0, HGDIOBJ(hbmp.0)) };
    let ok = unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            cell_w as i32,
            cell_h as i32,
            screen_dc.0,
            left,
            top,
            SRCCOPY,
        )
    };
    if ok.is_err() || unsafe { !IsWindow(hwnd).as_bool() } {
        unsafe { SelectObject(mem_dc.0, old_obj) };
        return None;
    }
    let byte_len = (cell_w as usize) * (cell_h as usize) * 4;
    let slice = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
    let mut sum = 0u64;
    let mut cnt = 0u64;
    for px in slice.as_chunks::<4>().0.iter().step_by(4) {
        let b = px[0] as u64;
        let g = px[1] as u64;
        let r = px[2] as u64;
        sum += (r * 30 + g * 59 + b * 11) / 100;
        cnt += 1;
    }
    unsafe { SelectObject(mem_dc.0, old_obj) };
    Some((sum / cnt.max(1)) as u8)
}

fn is_window_unoccluded_on_screen(hwnd: HWND, bounds: Rect) -> bool {
    if unsafe { IsIconic(hwnd).as_bool() } {
        return false;
    }
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) } as f64;
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) } as f64;
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) } as f64;
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) } as f64;
    if bounds.x < vx
        || bounds.y < vy
        || bounds.x + bounds.width > vx + vw
        || bounds.y + bounds.height > vy + vh
    {
        return false;
    }
    if unsafe { GetForegroundWindow() } != hwnd {
        return false;
    }
    let inset = 16.0_f64.min(bounds.width * 0.2).min(bounds.height * 0.2);
    let pts = [
        (bounds.x + bounds.width * 0.5, bounds.y + bounds.height * 0.5),
        (bounds.x + inset, bounds.y + inset),
        (bounds.x + bounds.width - inset, bounds.y + inset),
        (bounds.x + inset, bounds.y + bounds.height - inset),
        (bounds.x + bounds.width - inset, bounds.y + bounds.height - inset),
    ];
    for (px, py) in pts {
        let hit = unsafe { WindowFromPoint(POINT { x: px.round() as i32, y: py.round() as i32 }) };
        let root = unsafe { GetAncestor(hit, GA_ROOT) };
        if hit != hwnd && root != hwnd {
            return false;
        }
    }
    true
}

fn capture_window_image(
    hwnd: HWND,
    bounds: Rect,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
    private_window_only: bool,
) -> Result<(String, ImageMeta), String> {
    let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
    if screen_dc.0.is_invalid() {
        return Err("GetDC(NULL) failed".to_string());
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return Err("CreateCompatibleDC failed".to_string());
    }

    // Fast path: when foreground, unoccluded, and not private_window_only, BitBlt directly
    // (cropping at BitBlt level if region is requested) and encode from the GDI DIB slice with zero copies.
    let full_w = (bounds.width.round() as i32).clamp(1, 8192) as u32;
    let full_h = (bounds.height.round() as i32).clamp(1, 8192) as u32;
    if !private_window_only && full_w >= 24 && full_h >= 24 && is_window_unoccluded_on_screen(hwnd, bounds) {
        let (blt_x, blt_y, blt_w, blt_h, reg_ox, reg_oy, is_reg) = if let Some(reg) = region {
            let rx = (reg.x.floor() as i64).clamp(0, full_w as i64) as u32;
            let ry = (reg.y.floor() as i64).clamp(0, full_h as i64) as u32;
            let rx2 = ((reg.x + reg.width).ceil() as i64).clamp(0, full_w as i64) as u32;
            let ry2 = ((reg.y + reg.height).ceil() as i64).clamp(0, full_h as i64) as u32;
            let cw = rx2.saturating_sub(rx);
            let ch = ry2.saturating_sub(ry);
            if cw >= 24 && ch >= 24 {
                (bounds.x.round() as i32 + rx as i32, bounds.y.round() as i32 + ry as i32, cw, ch, rx as f64, ry as f64, true)
            } else {
                (bounds.x.round() as i32, bounds.y.round() as i32, full_w, full_h, 0.0, 0.0, false)
            }
        } else {
            (bounds.x.round() as i32, bounds.y.round() as i32, full_w, full_h, 0.0, 0.0, false)
        };
        if let Ok((hbmp, bits_ptr)) = create_top_down_dib(mem_dc.0, blt_w, blt_h) {
            let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
            let old_obj = unsafe { SelectObject(mem_dc.0, HGDIOBJ(hbmp.0)) };
            let blt_ok = unsafe {
                BitBlt(
                    mem_dc.0,
                    0,
                    0,
                    blt_w as i32,
                    blt_h as i32,
                    screen_dc.0,
                    blt_x,
                    blt_y,
                    SRCCOPY,
                )
            };
            if blt_ok.is_ok() {
                let byte_len = (blt_w as usize) * (blt_h as usize) * 4;
                let slice = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
                let res = capture_slice_to_encoded_image(
                    slice,
                    blt_w,
                    blt_h,
                    max_edge,
                    format,
                    max_bytes,
                    None,
                    true,
                );
                unsafe { SelectObject(mem_dc.0, old_obj) };
                if let Ok((b64, mut meta)) = res {
                    if is_reg {
                        meta.offset_x += reg_ox;
                        meta.offset_y += reg_oy;
                        meta.is_region = true;
                    }
                    return Ok((b64, meta));
                }
            } else {
                unsafe { SelectObject(mem_dc.0, old_obj) };
            }
        }
    }

    // PrintWindow fallback for occluded, off-screen, or private_window_only captures.
    if full_w >= 24 && full_h >= 24 {
        if let Ok(bgra) = capture_window_print_bgra(hwnd, full_w, full_h) {
            return capture_to_encoded_image(
                bgra,
                full_w,
                full_h,
                max_edge,
                format,
                max_bytes,
                region,
            )
            .map_err(|e| e.to_string());
        }
    }

    if private_window_only {
        return Err("Private window capture failed (PrintWindow unavailable; BitBlt fallback disabled in private_window_only mode)".to_string());
    }

    // Fallback: BitBlt against the virtual desktop intersection and preserve any clip offset.
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };

    let left = (bounds.x.round() as i32).max(vx);
    let top = (bounds.y.round() as i32).max(vy);
    let right = ((bounds.x + bounds.width).round() as i32).min(vx + vw);
    let bottom = ((bounds.y + bounds.height).round() as i32).min(vy + vh);
    let w = (right - left).max(0) as u32;
    let h = (bottom - top).max(0) as u32;
    if w < 24 || h < 24 {
        return Err(format!("Window bounds are off-screen or too small ({w}x{h})"));
    }

    let (hbmp, bits_ptr) = create_top_down_dib(mem_dc.0, w, h)?;
    let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
    let old_obj = unsafe { SelectObject(mem_dc.0, HGDIOBJ(hbmp.0)) };
    let blt_ok = unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            w as i32,
            h as i32,
            screen_dc.0,
            left,
            top,
            SRCCOPY,
        )
    };
    if blt_ok.is_err() {
        unsafe { SelectObject(mem_dc.0, old_obj) };
        return Err("PrintWindow and BitBlt both failed".to_string());
    }
    let byte_len = (w as usize) * (h as usize) * 4;
    let bgra = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) }.to_vec();
    unsafe { SelectObject(mem_dc.0, old_obj) };

    let cap_off_x = (left as f64) - bounds.x;
    let cap_off_y = (top as f64) - bounds.y;
    let adj_region = region.map(|r| Rect {
        x: r.x - cap_off_x,
        y: r.y - cap_off_y,
        width: r.width,
        height: r.height,
    });
    let (b64, mut meta) =
        capture_to_encoded_image(bgra, w, h, max_edge, format, max_bytes, adj_region)
            .map_err(|e| e.to_string())?;
    meta.offset_x += cap_off_x;
    meta.offset_y += cap_off_y;
    Ok((b64, meta))
}

fn is_chromium_window(exe_stem: &str, class_name: &str) -> bool {
    if class_name.eq_ignore_ascii_case("Chrome_WidgetWin_1") {
        return true;
    }
    matches!(
        exe_stem.to_ascii_lowercase().as_str(),
        "chrome" | "msedge" | "brave" | "chromium" | "vivaldi" | "opera" | "arc"
    )
}

fn warm_chromium_accessibility(hwnd: HWND) {
    const WM_GETOBJECT_MSG: u32 = 0x003D;
    const OBJID_CLIENT_ID: isize = -4;
    let mut res = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(
            hwnd,
            WM_GETOBJECT_MSG,
            WPARAM(0),
            LPARAM(OBJID_CLIENT_ID),
            SMTO_ABORTIFHUNG,
            200,
            Some(&mut res),
        );
    }
}

pub fn get_app_state(
    params: &GetStateParams,
    session: &SessionStore,
) -> Result<AppSnapshot, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let mut win = resolve_target_window(&params.app, params.window_id)?;
    assert_window_responds(win.hwnd, &params.app)?;

    let wid = hwnd_to_i64(win.hwnd);
    let mut elements = Vec::new();
    let mut lines = Vec::new();
    let mut focused_summary = None;
    let mut selected_text = None;
    let mut note_parts: Vec<String> = Vec::new();
    let mut visited = 0usize;
    let mut truncated_by_nodes = false;
    let mut truncated_by_depth = false;
    let mut id_counts: HashMap<String, usize> = HashMap::new();

    if params.include_ax {
        let is_chromium = is_chromium_window(&win.exe_stem, &win.class_name);
        let (uia, req, use_subtree) = if is_chromium {
            let (u, r) = create_uia_and_cache()?;
            (u, r, false)
        } else {
            let (u, r) = create_uia_and_subtree_cache()?;
            (u, r, true)
        };
        let root = unsafe { uia.ElementFromHandleBuildCache(win.uia_hwnd, &req) }.map_err(|e| {
            DesktopError::state_unavailable(format!("ElementFromHandleBuildCache failed: {e}"))
        })?;
        let uia_wid = hwnd_to_i64(win.uia_hwnd);
        walk_uia_tree(
            &root,
            &req,
            use_subtree,
            win.pid,
            false,
            params.interactive_only,
            "",
            uia_wid,
            win.bounds,
            0,
            params.max_tree_depth,
            params.max_tree_nodes,
            params.text_limit,
            &mut visited,
            &mut id_counts,
            &mut elements,
            Some(&mut lines),
            &mut truncated_by_nodes,
            &mut truncated_by_depth,
        );

        // Cold Chromium windows without `--force-renderer-accessibility` may expose only browser
        // chrome on the first UIA walk until WM_GETOBJECT / renderer accessibility warms up.
        if !truncated_by_nodes
            && !truncated_by_depth
            && is_chromium
            && !elements.iter().any(|e| e.role == "Document")
        {
            warm_chromium_accessibility(win.hwnd);
            for delay_ms in [120u64, 180, 220, 280] {
                std::thread::sleep(Duration::from_millis(delay_ms));
                if let Ok(retry_root) = unsafe { uia.ElementFromHandleBuildCache(win.uia_hwnd, &req) } {
                    elements.clear();
                    lines.clear();
                    id_counts.clear();
                    visited = 0;
                    truncated_by_nodes = false;
                    truncated_by_depth = false;
                    walk_uia_tree(
                        &retry_root,
                        &req,
                        false,
                        win.pid,
                        false,
                        params.interactive_only,
                        "",
                        uia_wid,
                        win.bounds,
                        0,
                        params.max_tree_depth,
                        params.max_tree_nodes,
                        params.text_limit,
                        &mut visited,
                        &mut id_counts,
                        &mut elements,
                        Some(&mut lines),
                        &mut truncated_by_nodes,
                        &mut truncated_by_depth,
                    );
                    if elements.iter().any(|e| e.role == "Document")
                        || truncated_by_nodes
                        || truncated_by_depth
                    {
                        break;
                    }
                }
            }
            if !truncated_by_nodes
                && !truncated_by_depth
                && !elements.iter().any(|e| e.role == "Document")
            {
                note_parts.push(
                    "Warning: Chromium renderer accessibility tree was not ready (no Document node exposed); retry `get_app_state` or `wait_for_state` if page content is still loading."
                        .into(),
                );
            }
        }

        // Also capture owned popup / menu windows for this process if open, deduplicating against
        // elements already exposed in the main window tree (e.g., Chrome context menus).
        let mut seen_rids: HashSet<Vec<i32>> = elements
            .iter()
            .filter(|e| !e.runtime_id.is_empty())
            .map(|e| e.runtime_id.clone())
            .collect();
        let mut seen_sigs: HashSet<(String, String, i64, i64)> = elements
            .iter()
            .filter_map(|e| {
                e.bounds.map(|b| {
                    (
                        e.role.clone(),
                        e.name.clone(),
                        b.x.round() as i64,
                        b.y.round() as i64,
                    )
                })
            })
            .collect();

        let popups = enum_process_popups(win.pid, win.hwnd);
        for (pop_hwnd, pop_title) in popups {
            if elements.len() >= params.max_tree_nodes {
                truncated_by_nodes = true;
                break;
            }
            if let Ok(pop_root) = unsafe { uia.ElementFromHandleBuildCache(pop_hwnd, &req) } {
                let mut pvisited = 0usize;
                let mut pop_elements = Vec::new();
                let mut pop_id_counts: HashMap<String, usize> = HashMap::new();
                let remaining = params.max_tree_nodes.saturating_sub(elements.len());
                walk_uia_tree(
                    &pop_root,
                    &req,
                    use_subtree,
                    win.pid,
                    false,
                    params.interactive_only,
                    "",
                    hwnd_to_i64(pop_hwnd),
                    win.bounds,
                    0,
                    params.max_tree_depth,
                    remaining,
                    params.text_limit,
                    &mut pvisited,
                    &mut pop_id_counts,
                    &mut pop_elements,
                    None,
                    &mut truncated_by_nodes,
                    &mut truncated_by_depth,
                );
                visited += pvisited;

                let mut deduped = Vec::new();
                for el in pop_elements {
                    let rid_dup = !el.runtime_id.is_empty() && seen_rids.contains(&el.runtime_id);
                    let sig = el.bounds.map(|b| {
                        (
                            el.role.clone(),
                            el.name.clone(),
                            b.x.round() as i64,
                            b.y.round() as i64,
                        )
                    });
                    let sig_dup = sig.as_ref().is_some_and(|s| seen_sigs.contains(s));
                    if rid_dup || sig_dup {
                        continue;
                    }
                    deduped.push((el, sig));
                }

                let has_meaningful = deduped.iter().any(|(e, _)| {
                    !is_non_clickable_role(&e.role) || !e.name.is_empty() || !e.actions.is_empty()
                });
                if !has_meaningful {
                    continue;
                }

                lines.push(format!(
                    "\nPopup window [{}] \"{}\":",
                    hwnd_to_i64(pop_hwnd),
                    pop_title
                ));
                for (mut el, sig) in deduped {
                    if elements.len() >= params.max_tree_nodes {
                        truncated_by_nodes = true;
                        break;
                    }
                    let new_idx = elements.len() + 1;
                    let base_key = format!("{}\0{}\0{}", el.role, el.automation_id, el.name_digest);
                    let occ = {
                        let c = id_counts.entry(base_key).or_insert(0);
                        *c += 1;
                        *c
                    };
                    el.index = new_idx;
                    el.element_id = compute_logical_element_id(
                        &el.role,
                        &el.automation_id,
                        &el.name_digest,
                        occ,
                    );
                    if !el.runtime_id.is_empty() {
                        seen_rids.insert(el.runtime_id.clone());
                    }
                    if let Some(s) = sig {
                        seen_sigs.insert(s);
                    }
                    lines.push(format_element_line(1, &el, win.bounds));
                    elements.push(el);
                }
            }
        }

        let (f, s) = read_focus_and_selection(&uia, win.pid, params.text_limit);
        focused_summary = f;
        selected_text = s;
    } else {
        note_parts.push("AX skipped (include_ax=false).".into());
    }

    // Re-read the live Win32 window title so post-action snapshots reflect rapid title updates.
    let mut fresh_title = get_window_text_str(win.hwnd);
    if is_chromium_window(&win.exe_stem, &win.class_name) {
        if let Some(doc_name) = elements
            .iter()
            .find(|e| e.role == "Document" && !e.name.trim().is_empty())
            .map(|e| e.name.trim().to_string())
        {
            for _ in 0..5 {
                if fresh_title.contains(&doc_name) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
                let updated = get_window_text_str(win.hwnd);
                if !updated.is_empty() {
                    fresh_title = updated;
                }
            }
        }
    }
    if !fresh_title.is_empty() {
        win.title = fresh_title.clone();
        if let Some(root_el) = elements.first_mut() {
            if root_el.index == 1 && root_el.role == "Window" {
                let limited = limit_text(&fresh_title, params.text_limit);
                if root_el.name != limited {
                    root_el.name = limited;
                    root_el.name_digest = name_digest(&root_el.name);
                    if !lines.is_empty() {
                        lines[0] = format_element_line(0, root_el, win.bounds);
                    }
                }
            }
        }
    }

    let mut image_meta = None;
    let mut screenshot_base64 = None;
    if params.include_screenshot {
        if win.is_minimized {
            note_parts.push("Window is minimized; screenshot skipped.".into());
        } else {
            match capture_window_image(
                win.hwnd,
                win.bounds,
                params.max_image_edge,
                params.image_format,
                params.max_image_bytes,
                params.region,
                params.private_window_only,
            ) {
                Ok((b64, meta)) => {
                    screenshot_base64 = Some(b64);
                    image_meta = Some(meta);
                }
                Err(msg) => {
                    if params.region.is_some() {
                        return Err(DesktopError::invalid_args(msg));
                    }
                    if !params.include_ax {
                        return Err(DesktopError::state_unavailable(msg));
                    }
                    note_parts.push(format!("Screenshot unavailable: {msg}"));
                }
            }
        }
    }

    let tree_text = lines.join("\n");
    let tree_hash = hash_tree_text(&tree_text);
    let prev_cached = session.get_by_window_id(wid);
    let ax_delta_summary = if params.include_ax {
        prev_cached
            .as_ref()
            .filter(|c| c.ax_valid && !c.elements.is_empty())
            .map(|c| compute_ax_delta_summary(&c.elements, &elements))
    } else {
        None
    };

    let ax_matches = params.since_tree_hash.is_some_and(|h| params.include_ax && h == tree_hash);
    let img_matches = match (params.since_image_hash.as_deref(), image_meta.as_ref()) {
        (Some(sh), Some(im)) => !sh.is_empty() && sh == im.image_hash,
        (None, None) => true,
        (None, Some(_)) => !params.include_screenshot,
        _ => false,
    };
    let unchanged = params.only_if_changed
        && ((params.since_tree_hash.is_some() && ax_matches && img_matches)
            || (params.since_tree_hash.is_none()
                && params.since_image_hash.is_some()
                && img_matches));

    let app_display = if let Some(ref tb) = win.taskbar_label {
        tb.clone()
    } else if !win.exe_stem.is_empty() {
        win.exe_stem.clone()
    } else {
        params.app.clone()
    };

    let image_meta_arc = image_meta.clone().map(Arc::new);
    if params.include_ax {
        session.put_ax_snapshot(CachedAppState {
            app_key: SessionStore::normalize_key(&params.app),
            app_name: app_display.clone(),
            pid: win.pid,
            window_id: wid,
            window_bounds: win.bounds,
            image_meta: image_meta_arc,
            elements: Arc::new(elements.clone()),
            tree_hash,
            ax_valid: true,
            updated_at: Instant::now(),
            process_start_time: win.process_start_time,
            last_unverified_action_sig: prev_cached.and_then(|c| c.last_unverified_action_sig),
        });
    } else if !session.update_screenshot_only(&params.app, wid, win.bounds, image_meta_arc.clone()) {
        session.put(CachedAppState {
            app_key: SessionStore::normalize_key(&params.app),
            app_name: app_display.clone(),
            pid: win.pid,
            window_id: wid,
            window_bounds: win.bounds,
            image_meta: image_meta_arc,
            elements: Arc::new(Vec::new()),
            tree_hash: 0,
            ax_valid: false,
            updated_at: Instant::now(),
            process_start_time: win.process_start_time,
            last_unverified_action_sig: None,
        });
    }

    Ok(AppSnapshot {
        app_name: app_display,
        pid: win.pid,
        window: WindowInfo {
            window_id: wid,
            pid: win.pid,
            title: win.title,
            class_name: win.class_name,
            bounds: win.bounds,
            is_focused: win.is_focused,
            is_minimized: win.is_minimized,
            is_maximized: win.is_maximized,
            is_popup: !win.owner.0.is_null(),
            display_id: win.display_id,
            scale_factor: win.scale_factor,
        },
        focused_summary,
        selected_text,
        tree_text: if unchanged { String::new() } else { tree_text },
        elements,
        image_meta,
        screenshot_base64: if unchanged { None } else { screenshot_base64 },
        ax_included: params.include_ax && !unchanged,
        tree_hash,
        truncated: truncated_by_nodes || truncated_by_depth,
        truncated_by_nodes,
        truncated_by_depth,
        visited_nodes: visited,
        note: if note_parts.is_empty() {
            None
        } else {
            Some(note_parts.join(" "))
        },
        captured_at: Instant::now(),
        unchanged,
        ax_delta_summary,
    })
}

pub fn query_elements(
    params: &QueryParams,
    session: &SessionStore,
) -> Result<QueryResult, DesktopError> {
    let _com = ComGuard::init()?;
    let win = resolve_target_window(&params.app, params.window_id)?;
    assert_window_responds(win.hwnd, &params.app)?;

    let use_subtree = !is_chromium_window(&win.exe_stem, &win.class_name);
    let (uia, req) = if use_subtree {
        create_uia_and_subtree_cache()?
    } else {
        create_uia_and_cache()?
    };
    let root = unsafe { uia.ElementFromHandleBuildCache(win.uia_hwnd, &req) }.map_err(|e| {
        DesktopError::state_unavailable(format!("ElementFromHandleBuildCache failed: {e}"))
    })?;

    let mut all_elements = Vec::new();
    let mut visited = 0usize;
    let mut walk_truncated_nodes = false;
    let mut walk_truncated_depth = false;
    let mut id_counts: HashMap<String, usize> = HashMap::new();
    let uia_wid = hwnd_to_i64(win.uia_hwnd);
    walk_uia_tree(
        &root,
        &req,
        use_subtree,
        win.pid,
        false,
        false,
        "",
        uia_wid,
        win.bounds,
        0,
        64,
        2500,
        TextLimit::Default500,
        &mut visited,
        &mut id_counts,
        &mut all_elements,
        None,
        &mut walk_truncated_nodes,
        &mut walk_truncated_depth,
    );

    if !walk_truncated_nodes
        && !walk_truncated_depth
        && is_chromium_window(&win.exe_stem, &win.class_name)
        && !all_elements.iter().any(|e| e.role == "Document")
    {
        warm_chromium_accessibility(win.hwnd);
        for delay_ms in [120u64, 180, 250] {
            std::thread::sleep(Duration::from_millis(delay_ms));
            if let Ok(retry_root) = unsafe { uia.ElementFromHandleBuildCache(win.uia_hwnd, &req) } {
                all_elements.clear();
                id_counts.clear();
                visited = 0;
                walk_truncated_nodes = false;
                walk_truncated_depth = false;
                walk_uia_tree(
                    &retry_root,
                    &req,
                    use_subtree,
                    win.pid,
                    false,
                    false,
                    "",
                    uia_wid,
                    win.bounds,
                    0,
                    64,
                    2500,
                    TextLimit::Default500,
                    &mut visited,
                    &mut id_counts,
                    &mut all_elements,
                    None,
                    &mut walk_truncated_nodes,
                    &mut walk_truncated_depth,
                );
                if all_elements.iter().any(|e| e.role == "Document")
                    || walk_truncated_nodes
                    || walk_truncated_depth
                {
                    break;
                }
            }
        }
    }

    let text_q = params.text.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let role_q = params.role.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let auto_q = params
        .automation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut matches = Vec::new();
    let mut truncated = false;
    for rec in &all_elements {
        if let Some(rq) = role_q {
            if !rec.role.eq_ignore_ascii_case(rq) {
                continue;
            }
        }
        if let Some(aq) = auto_q {
            if !rec.automation_id.eq_ignore_ascii_case(aq) {
                continue;
            }
        }
        if let Some(tq) = text_q {
            let hit = if params.exact {
                rec.name == tq || rec.value.as_deref() == Some(tq)
            } else {
                let tql = tq.to_ascii_lowercase();
                rec.name.to_ascii_lowercase().contains(&tql)
                    || rec
                        .value
                        .as_deref()
                        .map(|v| v.to_ascii_lowercase().contains(&tql))
                        .unwrap_or(false)
            };
            if !hit {
                continue;
            }
        }
        if matches.len() >= params.limit {
            truncated = true;
            break;
        }
        // Preserve original full-tree element `index` so `query_elements` and `get_app_state` share one index namespace.
        matches.push(rec.clone());
    }

    let app_display = if !win.exe_stem.is_empty() {
        win.exe_stem.clone()
    } else {
        params.app.clone()
    };

    session.put_ax_snapshot(CachedAppState {
        app_key: SessionStore::normalize_key(&params.app),
        app_name: app_display.clone(),
        pid: win.pid,
        window_id: hwnd_to_i64(win.hwnd),
        window_bounds: win.bounds,
        image_meta: None,
        elements: Arc::new(all_elements),
        tree_hash: 0,
        ax_valid: true,
        updated_at: Instant::now(),
        process_start_time: win.process_start_time,
        last_unverified_action_sig: None,
    });

    Ok(QueryResult {
        app_name: app_display,
        pid: win.pid,
        window_id: hwnd_to_i64(win.hwnd),
        window_bounds: win.bounds,
        matches,
        visited_nodes: visited,
        truncated,
    })
}

fn matches_live_element_record(el: &IUIAutomationElement, record: &ElementRecord) -> bool {
    let rid = read_cached_runtime_id(el);
    if !record.runtime_id.is_empty() && rid == record.runtime_id {
        return true;
    }
    let ctrl = unsafe { el.CachedControlType() }
        .map(|c| control_type_name(c.0))
        .unwrap_or("");
    if ctrl != record.role {
        return false;
    }
    let aid = unsafe { el.CachedAutomationId() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    if !record.automation_id.is_empty() && aid == record.automation_id {
        return true;
    }
    let name = unsafe { el.CachedName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    !record.name_digest.is_empty() && name_digest(&name) == record.name_digest
}

fn find_live_element(
    uia: &IUIAutomation,
    req: &IUIAutomationCacheRequest,
    record: &ElementRecord,
) -> Result<IUIAutomationElement, DesktopError> {
    let hwnd = i64_to_hwnd(record.window_hwnd);
    if !unsafe { IsWindow(hwnd) }.as_bool() {
        return Err(DesktopError::stale(
            "Observed window is no longer open; call `get_app_state` again.",
        ));
    }

    // Fast path 1: O(1) direct native HWND lookup when element owns a distinct child HWND.
    if record.native_hwnd != 0 && record.native_hwnd != record.window_hwnd {
        let nhwnd = i64_to_hwnd(record.native_hwnd);
        if unsafe { IsWindow(nhwnd) }.as_bool() {
            if let Ok(el) = unsafe { uia.ElementFromHandleBuildCache(nhwnd, req) } {
                if matches_live_element_record(&el, record) {
                    return Ok(el);
                }
            }
        }
    }

    // Fast path 2: O(1) hit-test at cached bounds center (+ up to 3 ControlView parents).
    if let Some(b) = record.bounds {
        if b.width > 1.0 && b.height > 1.0 {
            let pt = POINT {
                x: (b.x + b.width * 0.5).round() as i32,
                y: (b.y + b.height * 0.5).round() as i32,
            };
            if let Ok(hit) = unsafe { uia.ElementFromPointBuildCache(pt, req) } {
                if matches_live_element_record(&hit, record) {
                    return Ok(hit);
                }
                if let Ok(walker) = unsafe { uia.ControlViewWalker() } {
                    let mut cur = hit;
                    for _ in 0..3 {
                        let Ok(parent) = (unsafe { walker.GetParentElementBuildCache(&cur, req) }) else {
                            break;
                        };
                        if matches_live_element_record(&parent, record) {
                            return Ok(parent);
                        }
                        cur = parent;
                    }
                }
            }
        }
    }

    let root = unsafe { uia.ElementFromHandleBuildCache(hwnd, req) }.map_err(|_| {
        DesktopError::stale("Could not re-acquire observed window; call `get_app_state` again.")
    })?;

    // Fast path 3: UIA-native AutomationId descendant lookup.
    if !record.automation_id.is_empty() {
        let val = VARIANT::from(record.automation_id.as_str());
        if let Ok(cond) = unsafe { uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &val) } {
            if let Ok(found) = unsafe { root.FindFirstBuildCache(TreeScope_Descendants, &cond, req) } {
                if matches_live_element_record(&found, record) {
                    return Ok(found);
                }
            }
        }
    }

    let mut stack = vec![root];
    let mut visited = 0usize;
    let mut best_fallback: Option<IUIAutomationElement> = None;
    let mut unnamed_fallback: Option<IUIAutomationElement> = None;
    let mut unnamed_seen = 0usize;
    let wants_unnamed = record.automation_id.is_empty() && record.name_digest.is_empty();
    let target_unnamed_occ = record
        .element_id
        .rsplit_once('#')
        .and_then(|(_, n)| n.parse::<usize>().ok())
        .unwrap_or(1);

    while let Some(el) = stack.pop() {
        if visited >= MAX_UIA_RAW_NODES {
            break;
        }
        visited += 1;

        let rid = read_cached_runtime_id(&el);
        if !record.runtime_id.is_empty() && rid == record.runtime_id {
            return Ok(el);
        }

        let ctrl = unsafe { el.CachedControlType() }
            .map(|c| control_type_name(c.0))
            .unwrap_or("");
        let aid = unsafe { el.CachedAutomationId() }
            .map(|b| b.to_string())
            .unwrap_or_default();
        let name = unsafe { el.CachedName() }
            .map(|b| b.to_string())
            .unwrap_or_default();

        if best_fallback.is_none() {
            let role_ok = ctrl == record.role;
            let aid_ok = !record.automation_id.is_empty() && aid == record.automation_id;
            let name_ok = !record.name_digest.is_empty() && name_digest(&name) == record.name_digest;
            if role_ok && (aid_ok || name_ok) {
                best_fallback = Some(el.clone());
            } else if wants_unnamed && role_ok && aid.is_empty() && name.is_empty() {
                unnamed_seen += 1;
                if unnamed_seen == target_unnamed_occ {
                    unnamed_fallback = Some(el.clone());
                }
            }
        }

        if let Ok(children) = unsafe { el.GetCachedChildren() } {
            let count = unsafe { children.Length() }.unwrap_or(0);
            for i in (0..count).rev() {
                if let Ok(c) = unsafe { children.GetElement(i) } {
                    if let Ok(cc) = unsafe { c.BuildUpdatedCache(req) } {
                        stack.push(cc);
                    }
                }
            }
        }
    }

    best_fallback.or(unnamed_fallback).ok_or_else(|| {
        DesktopError::stale(format!(
            "Element [{}] ({} \"{}\") is no longer present; call `get_app_state` again.",
            record.index, record.role, record.name
        ))
    })
}

fn capture_live_tree_hash(hwnd: HWND, bounds: Rect) -> Option<u64> {
    let (uia, req) = create_uia_and_subtree_cache().ok()?;
    let root = unsafe { uia.ElementFromHandleBuildCache(hwnd, &req) }.ok()?;
    let mut elements = Vec::new();
    let mut lines = Vec::new();
    let mut visited = 0usize;
    let mut id_counts = HashMap::new();
    let mut tn = false;
    let mut td = false;
    walk_uia_tree(
        &root,
        &req,
        true,
        0,
        false,
        false,
        "",
        hwnd_to_i64(hwnd),
        bounds,
        0,
        64,
        1200,
        TextLimit::Default500,
        &mut visited,
        &mut id_counts,
        &mut elements,
        Some(&mut lines),
        &mut tn,
        &mut td,
    );
    Some(hash_tree_text(&lines.join("\n")))
}

fn fast_pre_action_hash(
    session: &SessionStore,
    window_id: i64,
    uia_hwnd: HWND,
    bounds: Rect,
) -> Option<u64> {
    session
        .get_fresh_tree_hash(window_id, Duration::from_millis(1500))
        .or_else(|| capture_live_tree_hash(uia_hwnd, bounds))
}

#[inline]
fn post_action_pause(cfg: &DesktopConfig, ms: u64) {
    if !cfg.skip_post_sleep {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

fn lookup_cached_element(
    cached: &CachedAppState,
    app: &str,
    element_index: Option<usize>,
    element_id: Option<&str>,
) -> Result<ElementRecord, DesktopError> {
    if !cached.ax_valid {
        return Err(DesktopError::stale(format!(
            "Element handles for `{app}` were invalidated; call `get_app_state` with include_ax=true."
        )));
    }
    let rec = if let Some(eid) = element_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = cached.elements.iter().find(|e| e.element_id == eid).cloned() {
            found
        } else if let Some(idx) = element_index.filter(|&i| i >= 1) {
            let max_idx = cached.elements.iter().map(|e| e.index).max().unwrap_or(0);
            if max_idx > 0 && idx > max_idx {
                return Err(DesktopError::invalid_index(format!(
                    "Element index {idx} is out of range (valid: 1..={max_idx}) for `{app}`; call `get_app_state` with include_ax=true."
                )));
            }
            cached
                .elements
                .iter()
                .find(|e| e.index == idx)
                .cloned()
                .ok_or_else(|| {
                    DesktopError::stale(format!(
                        "Element index {idx} not found in latest observation for `{app}`; call `get_app_state` with include_ax=true."
                    ))
                })?
        } else {
            return Err(DesktopError::stale(format!(
                "Element id `{eid}` not found in latest observation for `{app}`; call `get_app_state` with include_ax=true or `query_elements`."
            )));
        }
    } else if let Some(idx) = element_index {
        let max_idx = cached.elements.iter().map(|e| e.index).max().unwrap_or(0);
        if idx == 0 || (max_idx > 0 && idx > max_idx) {
            return Err(DesktopError::invalid_index(format!(
                "Element index {idx} is out of range (valid: 1..={max_idx}) for `{app}`; call `get_app_state` with include_ax=true."
            )));
        }
        cached
            .elements
            .iter()
            .find(|e| e.index == idx)
            .cloned()
            .ok_or_else(|| {
                DesktopError::stale(format!(
                    "Element index {idx} not found in latest observation for `{app}`; call `get_app_state` with include_ax=true."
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

fn require_cached_element(
    session: &SessionStore,
    app: &str,
    window_id: Option<i64>,
    element_index: Option<usize>,
    element_id: Option<&str>,
) -> Result<(CachedAppState, ElementRecord), DesktopError> {
    let win = resolve_target_window(app, window_id)?;
    let wid = hwnd_to_i64(win.hwnd);
    let cached = session.get_by_window_id(wid).ok_or_else(|| {
        DesktopError::observation_expired(format!(
            "No active observation for `{app}` window [{wid}] (observations expire after 10 minutes); call `get_app_state` with include_ax=true or `query_elements` first."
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
    let rec = lookup_cached_element(&cached, app, element_index, element_id)?;
    Ok((cached, rec))
}

fn is_pid_or_hwnd_foreground(hwnd: HWND, pid: u32) -> bool {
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

fn activate_window(hwnd: HWND) -> Result<bool, DesktopError> {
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

fn ensure_foreground_with_retry(hwnd: HWND, pid: u32) -> Result<bool, DesktopError> {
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

fn post_client_click(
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

fn verify_global_point(hwnd: HWND, expected_bounds: Rect, sx: i32, sy: i32) -> Result<(), DesktopError> {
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

fn map_virtual_screen_point(sx: i32, sy: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> (i32, i32) {
    let ax = (((sx - vx) as f64 + 0.5) * 65536.0 / (vw.max(1) as f64))
        .floor()
        .clamp(0.0, 65535.0) as i32;
    let ay = (((sy - vy) as f64 + 0.5) * 65536.0 / (vh.max(1) as f64))
        .floor()
        .clamp(0.0, 65535.0) as i32;
    (ax, ay)
}

fn screen_to_virtual_abs(sx: i32, sy: i32) -> (i32, i32) {
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
    map_virtual_screen_point(sx, sy, vx, vy, vw, vh)
}

fn modifier_vk(m: Modifier) -> VIRTUAL_KEY {
    match m {
        Modifier::Ctrl => VK_CONTROL,
        Modifier::Alt => VK_MENU,
        Modifier::Shift => VK_SHIFT,
        Modifier::Super => VK_LWIN,
    }
}

/// Checks physical modifier keys (explicitly excluding `VK_GAMEPAD_*` 0xC3..=0xDA)
/// so global SendInput never collides with a modifier key the user is holding.
fn ensure_no_user_modifiers_held(agent_held: &[VIRTUAL_KEY]) -> Result<(), DesktopError> {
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
            if agent_held.contains(&vk) {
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

struct HeldModifiersGuard {
    vks: Vec<VIRTUAL_KEY>,
}

impl HeldModifiersGuard {
    fn press(modifiers: &[Modifier]) -> Result<Self, DesktopError> {
        if modifiers.is_empty() {
            return Ok(Self { vks: Vec::new() });
        }
        let vks: Vec<VIRTUAL_KEY> = modifiers.iter().copied().map(modifier_vk).collect();
        ensure_no_user_modifiers_held(&[])?;
        let inputs: Vec<INPUT> = vks
            .iter()
            .map(|&vk| INPUT {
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
            })
            .collect();
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            return Err(DesktopError::action_failed("Failed to press modifier keys"));
        }
        Ok(Self { vks })
    }
}

impl Drop for HeldModifiersGuard {
    fn drop(&mut self) {
        if self.vks.is_empty() {
            return;
        }
        let inputs: Vec<INPUT> = self
            .vks
            .iter()
            .rev()
            .map(|&vk| INPUT {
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
            })
            .collect();
        unsafe {
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

static HOOK_SINK: OnceLock<Mutex<Option<mpsc::Sender<UserEvent>>>> = OnceLock::new();
static HOOK_CLOCK: OnceLock<Instant> = OnceLock::new();
static HOOK_LOST: AtomicBool = AtomicBool::new(false);

fn hook_now_ms() -> u64 {
    HOOK_CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn forward_hook_event(ev: UserEvent) {
    if let Some(sink) = HOOK_SINK.get() {
        if let Ok(guard) = sink.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(ev);
            }
        }
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let wp = wparam.0 as u32;
        let kind = match wp {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(UserEventKind::KeyDown {
                escape: k.vkCode == 0x1B,
            }),
            WM_KEYUP | WM_SYSKEYUP => Some(UserEventKind::KeyUp),
            _ => None,
        };
        if let Some(kind) = kind {
            forward_hook_event(UserEvent {
                kind,
                tag: k.dwExtraInfo,
                t_ms: hook_now_ms(),
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn ll_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let wp = wparam.0 as u32;
        let kind = match wp {
            WM_MOUSEMOVE => Some(UserEventKind::MouseMove {
                x: m.pt.x,
                y: m.pt.y,
            }),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => Some(UserEventKind::MouseDown),
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => Some(UserEventKind::MouseUp),
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => Some(UserEventKind::Scroll),
            _ => None,
        };
        if let Some(kind) = kind {
            forward_hook_event(UserEvent {
                kind,
                tag: m.dwExtraInfo,
                t_ms: hook_now_ms(),
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Scoped low-level keyboard/mouse monitor active only during multi-step operations.
/// Zero background threads when idle.
pub struct ScopedInputMonitor {
    rx: mpsc::Receiver<UserEvent>,
    thread_id: u32,
    arbiter: InputArbiter,
}

impl ScopedInputMonitor {
    pub fn start() -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let sink = HOOK_SINK.get_or_init(|| Mutex::new(None));
        *sink.lock().ok()? = Some(tx);
        HOOK_LOST.store(false, Ordering::SeqCst);
        hook_now_ms();
        let (ready_tx, ready_rx) = mpsc::channel::<Option<u32>>();
        std::thread::Builder::new()
            .name("waystone-desktop-monitor".into())
            .spawn(move || unsafe {
                let module = GetModuleHandleW(None)
                    .ok()
                    .map(|m| windows::Win32::Foundation::HINSTANCE(m.0))
                    .unwrap_or_default();
                let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), module, 0);
                let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), module, 0);
                let (kb, ms) = match (kb, ms) {
                    (Ok(k), Ok(m)) => (k, m),
                    (k, m) => {
                        if let Ok(h) = k {
                            let _ = UnhookWindowsHookEx(h);
                        }
                        if let Ok(h) = m {
                            let _ = UnhookWindowsHookEx(h);
                        }
                        let _ = ready_tx.send(None);
                        return;
                    }
                };
                let _ = ready_tx.send(Some(GetCurrentThreadId()));
                let mut msg = MSG::default();
                loop {
                    let gm = GetMessageW(&mut msg, None, 0, 0).0;
                    if gm == 0 {
                        break;
                    }
                    if gm == -1 {
                        HOOK_LOST.store(true, Ordering::SeqCst);
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(kb);
                let _ = UnhookWindowsHookEx(ms);
            })
            .ok()?;
        let thread_id = ready_rx.recv_timeout(Duration::from_millis(500)).ok()??;
        Some(Self {
            rx,
            thread_id,
            arbiter: InputArbiter::new(),
        })
    }

    pub fn set_expected_pointer(&mut self, x: i32, y: i32) {
        self.arbiter.set_expected_pointer(x, y);
    }

    pub fn check_user_takeover(&mut self) -> Result<(), DesktopError> {
        if HOOK_LOST.swap(false, Ordering::SeqCst) {
            return Err(DesktopError::action_failed(
                "Aborted: input safety hook stopped unexpectedly.",
            ));
        }
        while let Ok(ev) = self.rx.try_recv() {
            match self.arbiter.observe(ev, true) {
                ArbiterDecision::Ignore => {}
                ArbiterDecision::Interrupt => {
                    return Err(DesktopError::action_failed(
                        "Interrupted by user mouse/keyboard input.",
                    ));
                }
                ArbiterDecision::KillAll => {
                    return Err(DesktopError::action_failed(
                        "Emergency stop: Esc pressed twice by user.",
                    ));
                }
            }
        }
        Ok(())
    }
}

impl Drop for ScopedInputMonitor {
    fn drop(&mut self) {
        if let Some(sink) = HOOK_SINK.get() {
            if let Ok(mut g) = sink.lock() {
                *g = None;
            }
        }
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

fn align_cursor_before_click(sx: i32, sy: i32) -> Result<(), DesktopError> {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return Ok(());
    }
    let dx = (pt.x - sx).abs();
    let dy = (pt.y - sy).abs();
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

fn resolve_uia_hit_element(uia: &IUIAutomation, sx: i32, sy: i32, root_hwnd: HWND) -> Option<(String, String)> {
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

fn send_global_click(sx: i32, sy: i32, button: &str, count: u32) -> Result<(), DesktopError> {
    ensure_no_user_modifiers_held(&[])?;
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

fn is_non_clickable_role(role: &str) -> bool {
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

fn has_clickable_action(actions: &[String]) -> bool {
    actions.iter().any(|a| {
        matches!(
            a.as_str(),
            "invoke" | "toggle" | "select" | "expand_collapse" | "legacy_action"
        )
    })
}

fn click_verb(button: &str, count: u32) -> String {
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

fn find_expanded_combobox_for_listitem(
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

fn try_collapse_parent_combobox(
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

fn resolve_fresh_coord_context(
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
            d.work_area.x.round() as i32 + params.x,
            d.work_area.y.round() as i32 + params.y,
        )
    } else {
        (params.x, params.y)
    };

    let vb = layout.virtual_bounds;
    if tx < (vb.x.round() as i32 - 400)
        || ty < (vb.y.round() as i32 - 400)
        || tx > ((vb.x + vb.width).round() as i32 + 200)
        || ty > ((vb.y + vb.height).round() as i32 + 200)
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

    let cur = get_hwnd_rect(hwnd).unwrap_or(win.bounds);
    let tw = params.width.unwrap_or_else(|| cur.width.round() as i32).max(120);
    let th = params.height.unwrap_or_else(|| cur.height.round() as i32).max(80);
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
    if params.width.is_none() && params.height.is_none() {
        flags |= SWP_NOSIZE;
    }

    let ok = unsafe { SetWindowPos(hwnd, HWND::default(), tx, ty, tw, th, flags) };
    if ok.is_err() {
        return Err(DesktopError::action_failed(format!(
            "SetWindowPos failed for window [{wid}]"
        )));
    }
    std::thread::sleep(Duration::from_millis(60));

    // Across mixed-DPI monitors, WM_DPICHANGED may resize/reposition the window during the first move;
    // issue a second SetWindowPos pass if origin or requested size drifted.
    let mid = get_hwnd_rect(hwnd).unwrap_or(cur);
    let pos_drift = (mid.x - tx as f64).abs() > 2.0 || (mid.y - ty as f64).abs() > 2.0;
    let size_drift = (params.width.is_some() && (mid.width - tw as f64).abs() > 4.0)
        || (params.height.is_some() && (mid.height - th as f64).abs() > 4.0);
    if pos_drift || size_drift {
        let mut flags2 = SWP_NOZORDER | SWP_NOACTIVATE;
        if params.width.is_none() && params.height.is_none() {
            flags2 |= SWP_NOSIZE;
        }
        let _ = unsafe { SetWindowPos(hwnd, HWND::default(), tx, ty, tw, th, flags2) };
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

    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredVerified,
        via: "set_window_pos".into(),
        message: format!(
            "Moved window [{wid}] to ({:.0}, {:.0}, {:.0}x{:.0}).",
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
        if cfg.safety_gate {
            safety::check_target_element(&rec.role, &rec.name, &cached.app_name, params.confirm)?;
        }
        assert_input_allowed_for_pid(cached.pid)?;
        let hwnd = i64_to_hwnd(cached.window_id);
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

    if params.verify_patch.unwrap_or(cfg.verify_visual_patch)
        && matches!(params.coord_space, CoordSpace::Screenshot | CoordSpace::Normalized)
    {
        if let Some(ref meta) = img_meta {
            if meta.patch_grid.len() == 256 && bounds.width > 0.0 && bounds.height > 0.0 {
                let norm_x = (sx - bounds.x) / bounds.width;
                let norm_y = (sy - bounds.y) / bounds.height;
                if let Some(live_luma) = sample_live_cell_luma(win_hwnd, sxi, syi, bounds) {
                    if !patch_cell_matches(&meta.patch_grid, norm_x, norm_y, live_luma, 36) {
                        return Err(DesktopError::stale(
                            "Visual target under screenshot/normalized coordinates changed since last observation; call `get_app_state` again.",
                        ));
                    }
                }
            }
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
        send_global_click(sxi, syi, &params.mouse_button, params.click_count)?;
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

    let (win_hwnd, uia_hwnd, wid, bounds, sx, sy) = if params.element_index.is_some()
        || params.element_id.is_some()
    {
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

    let use_global = params.hover_method == "global"
        || (params.hover_method == "auto" && cfg.allow_global_input);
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
        Some(params.element_index),
        params.element_id.as_deref(),
    )?;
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
        "increment" | "decrement" => {
            let p = unsafe { el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) }
                .map_err(|_| DesktopError::not_supported("Element does not support range increment/decrement"))?;
            let cur = unsafe { p.CurrentValue() }.unwrap_or(0.0);
            let step = unsafe { p.CurrentSmallChange() }.unwrap_or(1.0).max(1.0);
            let next = if act == "increment" { cur + step } else { cur - step };
            unsafe { p.SetValue(next) }.map_err(|e| DesktopError::uncertain(format!("Range SetValue failed: {e}")))?;
        }
        other => {
            return Err(DesktopError::invalid_args(format!(
                "Unsupported action `{other}` (supported: invoke, default_action, toggle, select, expand, collapse, focus, increment, decrement)"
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

fn compute_scroll_wheel_delta(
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

fn post_wheel(hwnd: HWND, sx: i32, sy: i32, dir: &str, delta: i32) -> Result<(), DesktopError> {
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
    let (bounds, img_meta) = resolve_fresh_coord_context(&win, params.coord_space, session)?;
    assert_input_allowed_for_pid(pid)?;
    assert_window_responds(hwnd, &params.app)?;

    let (fx, fy) = resolve_point_to_screen(
        params.from_x,
        params.from_y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        bounds,
        img_meta.as_deref(),
    )?;
    let (tx, ty) = resolve_point_to_screen(
        params.to_x,
        params.to_y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        bounds,
        img_meta.as_deref(),
    )?;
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
        let in_top_44px =
            fyi >= before_rect.y.round() as i32 && (fyi - before_rect.y.round() as i32) <= 44;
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
        let mut monitor = ScopedInputMonitor::start();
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
            let px = (fxi as f64 + (txi - fxi) as f64 * t).round() as i32;
            let py = (fyi as f64 + (tyi - fyi) as f64 * t).round() as i32;
            if let Some(m) = monitor.as_mut() {
                if let Err(err) = m.check_user_takeover() {
                    send_mouse(0, 0, up_flag);
                    return Err(err);
                }
                m.set_expected_pointer(px, py);
            }
            let cx = (ax0 as f64 + (ax1 - ax0) as f64 * t).round() as i32;
            let cy = (ay0 as f64 + (ay1 - ay0) as f64 * t).round() as i32;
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
            let exp_dx = (txi - fxi) as f64;
            let exp_dy = (tyi - fyi) as f64;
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
                params.from_x, params.from_y, params.to_x, params.to_y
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

fn push_vk_tap(inputs: &mut Vec<INPUT>, vk: VIRTUAL_KEY) {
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

fn send_global_unicode_text(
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

fn matches_single_variant(before: &str, after: &str, expected: &str) -> bool {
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

fn matches_inserted_text(before: &str, after: &str, expected: &str) -> bool {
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

fn preview_for_error(s: &str) -> String {
    let shown = limit_text(s, TextLimit::Chars(60));
    format!("{shown:?} (len={})", s.chars().count())
}

fn read_uia_value(el: &IUIAutomationElement) -> Option<String> {
    let vp = unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }.ok()?;
    unsafe { vp.CurrentValue() }.ok().map(|b| b.to_string())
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
    if cfg.safety_gate {
        let is_term = safety::is_terminal_context("", "", &params.app);
        safety::check_type_text(&params.text, is_term, params.confirm)?;
    }
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let mut live_el: Option<IUIAutomationElement> = None;
    let mut before_val: Option<String> = None;
    let mut is_password = false;
    let mut focused_desc = String::new();

    let (hwnd, win_hwnd, pid) = if params.element_index.is_some() || params.element_id.is_some() {
        let (c, rec) = require_cached_element(
            session,
            &params.app,
            params.window_id,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        assert_input_allowed_for_pid(c.pid)?;
        is_password = rec.is_password;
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
        (target, top_hwnd, c.pid)
    } else {
        let w = resolve_target_window(&params.app, params.window_id)?;
        (w.hwnd, w.hwnd, w.pid)
    };
    assert_input_allowed_for_pid(pid)?;
    assert_window_responds(win_hwnd, &params.app)?;

    let use_global = params.key_method == "global"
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

    let mut monitor = if params.text.chars().count() > 40 {
        ScopedInputMonitor::start()
    } else {
        None
    };
    send_global_unicode_text(&params.text, monitor.as_mut())?;
    drop(monitor);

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
                                via: "global_unicode".into(),
                                message: format!(
                                    "Typed and verified {} char(s) via global SendInput.",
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
        via: "global_unicode".into(),
        message: format!("Typed {} char(s) via global SendInput.", params.text.chars().count()),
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
    let (vk, vk_needs_shift) = if let Some(v) = to_windows_vk(parsed.key) {
        (v, false)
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
    if cfg.safety_gate {
        safety::check_press_key(&parsed, None, Some(&w.title), params.confirm)?;
    }
    let (hwnd, pid, win_bounds) = (w.hwnd, w.pid, w.bounds);
    assert_input_allowed_for_pid(pid)?;
    assert_window_responds(hwnd, &params.app)?;
    let pre_hash = fast_pre_action_hash(session, hwnd_to_i64(hwnd), hwnd, win_bounds);

    let use_global = params.key_method == "global"
        || (params.key_method == "auto" && !parsed.modifiers.is_empty() && cfg.allow_global_input);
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
        let mut mod_vks: Vec<VIRTUAL_KEY> = parsed
            .modifiers
            .iter()
            .map(|m| match m {
                Modifier::Ctrl => VK_CONTROL,
                Modifier::Alt => VK_MENU,
                Modifier::Shift => VK_SHIFT,
                Modifier::Super => VK_LWIN,
            })
            .collect();
        if vk_needs_shift && !mod_vks.contains(&VK_SHIFT) {
            mod_vks.push(VK_SHIFT);
        }
        let mut inputs = Vec::new();
        for &mvk in &mod_vks {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: mvk,
                        wScan: 0,
                        dwFlags: KEYBD_EVENT_FLAGS(0),
                        time: 0,
                        dwExtraInfo: EVENT_TAG,
                    },
                },
            });
        }
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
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
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: EVENT_TAG,
                },
            },
        });
        for &mvk in mod_vks.iter().rev() {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: mvk,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: EVENT_TAG,
                    },
                },
            });
        }
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            return Err(DesktopError::action_failed("SendInput press_key failed"));
        }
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
        Some(params.element_index),
        params.element_id.as_deref(),
    )?;
    if cfg.safety_gate {
        safety::check_target_element(&rec.role, &rec.name, &cached.app_name, params.confirm)?;
        if !params.value.is_empty() {
            let is_term = safety::is_terminal_context(&rec.role, &rec.class_name, &cached.app_name);
            safety::check_type_text(&params.value, is_term, params.confirm)?;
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
        let num = params.value.trim().parse::<f64>().map_err(|_| {
            DesktopError::invalid_args(format!(
                "Element [{}] expects a numeric value for RangeValuePattern",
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

static OVERLAY_GEN: AtomicU64 = AtomicU64::new(0);

pub fn clear_overlays() {
    OVERLAY_GEN.fetch_add(1, Ordering::SeqCst);
}

fn virtual_screen_rect() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN) as f64,
            y: GetSystemMetrics(SM_YVIRTUALSCREEN) as f64,
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as f64,
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as f64,
        }
    }
}

pub fn annotate_screen(
    params: &AnnotateParams,
    session: &SessionStore,
) -> Result<String, DesktopError> {
    ensure_per_monitor_dpi_aware();
    if params.action == AnnotateAction::Clear {
        clear_overlays();
        return Ok("Cleared on-screen annotations.".into());
    }
    if params.items.is_empty() {
        return Err(DesktopError::invalid_args(
            "`items` must not be empty when action is `draw`",
        ));
    }

    let vscreen = virtual_screen_rect();
    let mut resolved = Vec::with_capacity(params.items.len());
    let mut primary_wid = 0i64;

    for item in &params.items {
        let mut rect_opt = None;
        let (bounds, img_meta, wid) = if let Some(ref app) = item.app {
            if item.element_index.is_some() || item.element_id.is_some() {
                let (cached, rec) = require_cached_element(
                    session,
                    app,
                    item.window_id,
                    item.element_index,
                    item.element_id.as_deref(),
                )?;
                rect_opt = rec.bounds;
                (cached.window_bounds, cached.image_meta.clone(), cached.window_id)
            } else {
                let win = resolve_target_window(app, item.window_id)?;
                let (b, im) = resolve_fresh_coord_context(&win, item.coord_space, session)?;
                (b, im, hwnd_to_i64(win.hwnd))
            }
        } else if let Some(wid) = item.window_id {
            if let Some(cached) = session.get_by_window_id(wid) {
                (cached.window_bounds, cached.image_meta.clone(), wid)
            } else {
                (vscreen, None, wid)
            }
        } else {
            (vscreen, None, 0)
        };
        if primary_wid == 0 && wid != 0 {
            primary_wid = wid;
        }

        let rect = if let Some(r) = rect_opt {
            r
        } else {
            let x = item.x.ok_or_else(|| {
                DesktopError::invalid_args("Annotation item requires (`x`, `y`) or (`app` + `element_index`/`element_id`)")
            })?;
            let y = item.y.ok_or_else(|| {
                DesktopError::invalid_args("Annotation item requires (`x`, `y`) or (`app` + `element_index`/`element_id`)")
            })?;
            let (sx, sy) = resolve_point_to_screen(
                x,
                y,
                item.coord_space,
                item.screenshot_id.as_deref(),
                bounds,
                img_meta.as_deref(),
            )?;
            let (sw, sh) = match item.coord_space {
                crate::model::CoordSpace::Normalized => (
                    item.width.map(|w| w * bounds.width / 1000.0).unwrap_or(48.0),
                    item.height.map(|h| h * bounds.height / 1000.0).unwrap_or(48.0),
                ),
                _ => (item.width.unwrap_or(48.0), item.height.unwrap_or(48.0)),
            };
            Rect {
                x: sx,
                y: sy,
                width: sw.max(8.0),
                height: sh.max(8.0),
            }
        };

        let to_point = if let (Some(tx), Some(ty)) = (item.to_x, item.to_y) {
            Some(resolve_point_to_screen(
                tx,
                ty,
                item.coord_space,
                item.screenshot_id.as_deref(),
                bounds,
                img_meta.as_deref(),
            )?)
        } else {
            None
        };

        resolved.push(ResolvedAnnotation {
            shape: item.shape,
            rect,
            to_point,
            label: item.label.clone(),
            step: item.step,
            color: crate::overlay_render::parse_color_bgra(item.color.as_deref()),
        });
    }

    let Some((ox, oy, canvas)) = crate::overlay_render::render_annotations(&resolved) else {
        return Err(DesktopError::invalid_args("No drawable annotations"));
    };

    let my_gen = OVERLAY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let duration_ms = params.duration_ms.clamp(250, 30_000);

    std::thread::Builder::new()
        .name("waystone-desktop-overlay".into())
        .spawn(move || unsafe {
            let class_w: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title_w: Vec<u16> = "Waystone Guide Overlay\0".encode_utf16().collect();
            let hinst = GetModuleHandleW(None)
                .ok()
                .map(|h| windows::Win32::Foundation::HINSTANCE(h.0))
                .unwrap_or_default();
            let ex_style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE;
            let Ok(hwnd) = CreateWindowExW(
                ex_style,
                windows::core::PCWSTR(class_w.as_ptr()),
                windows::core::PCWSTR(title_w.as_ptr()),
                WS_POPUP,
                ox,
                oy,
                canvas.width as i32,
                canvas.height as i32,
                None,
                None,
                hinst,
                None,
            ) else {
                return;
            };
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: canvas.width as i32,
                    biHeight: -(canvas.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            if let Ok(hbmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                if !bits.is_null() {
                    std::ptr::copy_nonoverlapping(
                        canvas.bgra.as_ptr(),
                        bits as *mut u8,
                        canvas.bgra.len(),
                    );
                    let old = SelectObject(mem_dc, HGDIOBJ(hbmp.0));
                    let pt_dst = POINT { x: ox, y: oy };
                    let sz = SIZE {
                        cx: canvas.width as i32,
                        cy: canvas.height as i32,
                    };
                    let pt_src = POINT { x: 0, y: 0 };
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    let _ = UpdateLayeredWindow(
                        hwnd,
                        screen_dc,
                        Some(&pt_dst),
                        Some(&sz),
                        mem_dc,
                        Some(&pt_src),
                        windows::Win32::Foundation::COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    );
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    SelectObject(mem_dc, old);
                }
                let _ = DeleteObject(HGDIOBJ(hbmp.0));
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            let deadline = Instant::now() + Duration::from_millis(duration_ms);
            let mut msg = MSG::default();
            while Instant::now() < deadline && OVERLAY_GEN.load(Ordering::SeqCst) == my_gen {
                while PeekMessageW(&mut msg, hwnd, 0, 0, PM_NOREMOVE).as_bool() {
                    if !PeekMessageW(&mut msg, hwnd, 0, 0, windows::Win32::UI::WindowsAndMessaging::PM_REMOVE).as_bool() {
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            let _ = DestroyWindow(hwnd);
        })
        .map_err(|e| DesktopError::action_failed(format!("Failed to spawn overlay thread: {e}")))?;

    let _ = primary_wid;
    Ok(format!(
        "Rendered {} annotation(s) on-screen for {}ms.",
        resolved.len(),
        duration_ms
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_win(pid: u32, exe_stem: &str, title: &str, focused: bool) -> RawWindow {
        RawWindow {
            hwnd: HWND(pid as usize as *mut c_void),
            uia_hwnd: HWND(pid as usize as *mut c_void),
            pid,
            process_start_time: None,
            title: title.to_string(),
            class_name: String::new(),
            exe_name: format!("{exe_stem}.exe"),
            exe_stem: exe_stem.to_string(),
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: 1200.0,
                height: 800.0,
            },
            is_focused: focused,
            is_minimized: false,
            is_maximized: false,
            owner: HWND(std::ptr::null_mut()),
            is_taskbar: false,
            taskbar_label: None,
            display_id: Some("display-1".into()),
            scale_factor: Some(1.0),
        }
    }

    #[test]
    fn match_app_tier_prefers_exact_exe_over_focused_browser_title() {
        let chrome = mk_win(100, "chrome", "paulwongkwan/Waystone - Google Chrome", true);
        let waystone = mk_win(200, "waystone", "Waystone", false);

        let chrome_tier = match_app_tier(&chrome, "waystone").unwrap();
        let waystone_tier = match_app_tier(&waystone, "waystone").unwrap();

        assert!(waystone_tier > chrome_tier);
        assert!(rank_matched_window(&waystone, waystone_tier) > rank_matched_window(&chrome, chrome_tier));
    }

    #[test]
    fn list_windows_isolates_top_tier_pid_and_drops_tiny_helpers() {
        let main_ws = mk_win(200, "waystone", "Waystone", true);
        let mut tiny_helper = mk_win(200, "waystone", "", false);
        tiny_helper.hwnd = HWND(201usize as *mut c_void);
        tiny_helper.bounds = Rect {
            x: 0.0,
            y: 0.0,
            width: 22.0,
            height: 22.0,
        };
        let chrome = mk_win(100, "chrome", "Privacy Policy — Waystone - Google Chrome", false);

        let wins = filter_list_windows(vec![chrome, tiny_helper, main_ws], "waystone", None, &[]);
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].pid, 200);
    }

    #[test]
    fn lookup_cached_element_separates_invalid_index_and_supports_element_id() {
        let store = SessionStore::new();
        assert!(store.get_by_window_id(456).is_none());

        let state = CachedAppState {
            app_key: "waystone".into(),
            app_name: "waystone".into(),
            pid: 123,
            window_id: 456,
            window_bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            image_meta: None,
            elements: Arc::new(vec![ElementRecord {
                index: 25,
                element_id: "rt:42.456.4".into(),
                runtime_id: vec![42, 456, 4],
                automation_id: String::new(),
                name: "Settings".into(),
                name_digest: name_digest("Settings"),
                role: "TabItem".into(),
                class_name: String::new(),
                value: None,
                is_enabled: true,
                is_focused: false,
                is_password: false,
                toggle_state: None,
                native_hwnd: 0,
                window_hwnd: 456,
                bounds: None,
                actions: vec!["invoke".into()],
            }]),
            tree_hash: 1,
            ax_valid: true,
            process_start_time: None,
            last_unverified_action_sig: None,
            updated_at: Instant::now(),
        };
        store.put(state);
        let cached = store.get_by_window_id(456).unwrap();

        let err0 = lookup_cached_element(&cached, "waystone", Some(0), None).unwrap_err();
        assert_eq!(err0.code, crate::model::ErrorCode::InvalidIndex);
        let err_big = lookup_cached_element(&cached, "waystone", Some(999999), None).unwrap_err();
        assert_eq!(err_big.code, crate::model::ErrorCode::InvalidIndex);

        let by_id = lookup_cached_element(&cached, "waystone", None, Some("rt:42.456.4")).unwrap();
        assert_eq!(by_id.index, 25);
        assert_eq!(by_id.name, "Settings");

        // Stale element_id with valid element_index falls back to index cleanly.
        let fallback =
            lookup_cached_element(&cached, "waystone", Some(25), Some("rt:stale.999")).unwrap();
        assert_eq!(fallback.index, 25);
        assert_eq!(fallback.name, "Settings");

        // Unknown app returns AppNotFound consistently in require_cached_element.
        let err_app =
            require_cached_element(&store, "NoSuchAppXYZ123", None, Some(1), None).unwrap_err();
        assert_eq!(err_app.code, crate::model::ErrorCode::AppNotFound);
    }

    #[test]
    fn legacy_action_is_clickable_and_non_uwp_window_keeps_frame() {
        assert!(has_clickable_action(&["legacy_action".to_string()]));
        let h = HWND(99usize as *mut c_void);
        assert_eq!(
            resolve_uwp_core_window(h, 42, "notepad.exe", "Notepad"),
            (42, h)
        );
    }

    #[test]
    fn non_clickable_containers_including_scrollable_document_are_rejected() {
        for role in ["Document", "Pane", "List", "Window", "Text"] {
            assert!(is_non_clickable_role(role), "{role} should be non-clickable");
        }
        assert!(!has_clickable_action(&["scroll".into()]));
        assert!(has_clickable_action(&["invoke".into()]));
        assert!(has_clickable_action(&["toggle".into()]));
        assert!(has_clickable_action(&["select".into()]));
    }

    #[test]
    fn scroll_rejects_zero_or_negative_pages() {
        let store = SessionStore::new();
        let cfg = DesktopConfig::default();
        for bad in [0.0, -1.0, f64::NAN] {
            let err = scroll(
                &ScrollParams {
                    app: "waystone".into(),
                    window_id: None,
                    element_index: None,
                    element_id: None,
                    x: Some(100.0),
                    y: Some(100.0),
                    coord_space: crate::model::CoordSpace::Window,
                    screenshot_id: None,
                    direction: "down".into(),
                    pages: bad,
                },
                &cfg,
                &store,
            )
            .unwrap_err();
            assert_eq!(err.code, crate::model::ErrorCode::InvalidArgs);
        }
    }

    #[test]
    fn list_windows_excludes_workerw_and_taskbar_for_explorer_but_allows_taskbar_query() {
        let mut progman = mk_win(100, "explorer", "Program Manager", false);
        progman.class_name = "Progman".into();
        let mut workerw = mk_win(100, "explorer", "", false);
        workerw.hwnd = HWND(101usize as *mut c_void);
        workerw.class_name = "WorkerW".into();
        let mut taskbar = mk_win(100, "explorer", "", false);
        taskbar.hwnd = HWND(102usize as *mut c_void);
        taskbar.class_name = "Shell_TrayWnd".into();
        taskbar.is_taskbar = true;
        taskbar.taskbar_label = Some("Taskbar".into());

        let exp_wins = filter_list_windows(
            vec![progman.clone(), workerw.clone(), taskbar.clone()],
            "explorer",
            None,
            &[],
        );
        assert_eq!(exp_wins.len(), 1);
        assert_eq!(exp_wins[0].title, "Program Manager");

        let tb_wins = filter_list_windows(vec![progman, workerw, taskbar], "Taskbar", None, &[]);
        assert_eq!(tb_wins.len(), 1);
        assert_eq!(tb_wins[0].title, "Taskbar");
    }

    #[test]
    fn matches_inserted_text_detects_dropped_newlines_and_emoji_while_accepting_valid_inserts() {
        assert!(matches_inserted_text("", "git", "git"));
        assert!(matches_inserted_text("git", "git 測試 👍", " 測試 👍"));
        assert!(!matches_inserted_text("git", "git 測試 ", " 測試 👍"));
        assert!(matches_inserted_text("", "A\nB", "A\nB"));
        assert!(matches_inserted_text("", "A\r\nB", "A\nB"));
        assert!(!matches_inserted_text("", "AB", "A\nB"));
        let long_x = "x".repeat(300);
        assert!(matches_inserted_text("", &long_x, &long_x));
        let appended = format!("{long_x}{}", "y".repeat(60));
        assert!(matches_inserted_text(&long_x, &appended, &"y".repeat(60)));
        assert!(!matches_inserted_text("abc", "abc", "x"));
        assert!(!matches_inserted_text("", "", ""));
    }

    #[test]
    fn map_virtual_screen_point_handles_negative_and_multi_monitor_coords() {
        // Two 1920x1080 monitors: left at (-1920, -200), primary at (0, 0), right at (1920, 0)
        // Virtual desktop: vx=-1920, vy=-200, vw=5760, vh=1280
        let vx = -1920;
        let vy = -200;
        let vw = 5760;
        let vh = 1280;
        for (sx, sy) in [(-1920, -200), (-960, 400), (0, 0), (1920, 500), (3839, 1079)] {
            let (ax, ay) = map_virtual_screen_point(sx, sy, vx, vy, vw, vh);
            assert!((0..=65535).contains(&ax));
            assert!((0..=65535).contains(&ay));
            let rx = vx + ((ax as i64 * vw as i64) / 65536) as i32;
            let ry = vy + ((ay as i64 * vh as i64) / 65536) as i32;
            assert_eq!(rx, sx, "x mismatch for ({sx}, {sy}) -> ax={ax}");
            assert_eq!(ry, sy, "y mismatch for ({sx}, {sy}) -> ay={ay}");
        }
    }

    #[test]
    fn filter_list_windows_filters_by_display_id_and_primary() {
        let mut w1 = mk_win(200, "waystone", "Main", true);
        w1.display_id = Some("display-1".into());
        let mut w2 = mk_win(200, "waystone", "Secondary", false);
        w2.hwnd = HWND(201usize as *mut c_void);
        w2.display_id = Some("display-2".into());

        let displays = vec![
            DisplayInfo {
                id: "display-1".into(),
                name: r"\\.\DISPLAY1".into(),
                index: 1,
                is_primary: true,
                bounds: Rect { x: 0.0, y: 0.0, width: 1920.0, height: 1080.0 },
                work_area: Rect { x: 0.0, y: 0.0, width: 1920.0, height: 1040.0 },
                dpi_x: 96,
                dpi_y: 96,
                scale_factor: 1.0,
            },
            DisplayInfo {
                id: "display-2".into(),
                name: r"\\.\DISPLAY2".into(),
                index: 2,
                is_primary: false,
                bounds: Rect { x: -1920.0, y: 0.0, width: 1920.0, height: 1080.0 },
                work_area: Rect { x: -1920.0, y: 0.0, width: 1920.0, height: 1040.0 },
                dpi_x: 144,
                dpi_y: 144,
                scale_factor: 1.5,
            },
        ];

        let primary = filter_list_windows(vec![w1.clone(), w2.clone()], "waystone", Some("primary"), &displays);
        assert_eq!(primary.len(), 1);
        assert_eq!(primary[0].title, "Main");

        let d2 = filter_list_windows(vec![w1, w2], "waystone", Some("display-2"), &displays);
        assert_eq!(d2.len(), 1);
        assert_eq!(d2[0].title, "Secondary");
    }

    #[test]
    fn is_chromium_window_matches_chromium_apps_only() {
        assert!(is_chromium_window("chrome", "Chrome_WidgetWin_1"));
        assert!(is_chromium_window("msedge", "Chrome_WidgetWin_1"));
        assert!(is_chromium_window("anything", "Chrome_WidgetWin_1"));
        assert!(is_chromium_window("brave", "CustomClass"));
        assert!(!is_chromium_window("waystone", "SlintWindow"));
        assert!(!is_chromium_window("notepad", "Notepad"));
    }

    #[test]
    fn resolve_target_window_handles_stale_title_and_wrong_pid_mismatch() {
        let mut w_chrome = mk_win(200, "chrome", "MM Clicked A - Google Chrome", true);
        w_chrome.hwnd = HWND(1838412usize as *mut c_void);
        let mut w_notepad = mk_win(300, "notepad", "Untitled - Notepad", false);
        w_notepad.hwnd = HWND(999001usize as *mut c_void);

        // Stale window title with valid window_id still resolves the window directly.
        let found = resolve_target_window_in(
            vec![w_chrome.clone(), w_notepad.clone()],
            "MM Test",
            Some(1838412),
        )
        .unwrap();
        assert_eq!(hwnd_to_i64(found.hwnd), 1838412);

        // Empty app string with valid window_id resolves directly.
        let found_empty = resolve_target_window_in(
            vec![w_chrome.clone(), w_notepad.clone()],
            "",
            Some(1838412),
        )
        .unwrap();
        assert_eq!(hwnd_to_i64(found_empty.hwnd), 1838412);

        // Explicitly naming a different running app or PID rejects mismatched window_id.
        let err_exe = resolve_target_window_in(
            vec![w_chrome.clone(), w_notepad.clone()],
            "notepad",
            Some(1838412),
        )
        .unwrap_err();
        assert_eq!(err_exe.code, crate::model::ErrorCode::Stale);

        let err_pid = resolve_target_window_in(
            vec![w_chrome, w_notepad],
            "300",
            Some(1838412),
        )
        .unwrap_err();
        assert_eq!(err_pid.code, crate::model::ErrorCode::Stale);
    }

    #[test]
    fn list_windows_distinguishes_unknown_display_from_empty_display() {
        let mut w = mk_win(200, "chrome", "MM Test", true);
        w.display_id = Some("display-2".into());
        let displays = vec![
            DisplayInfo {
                id: "display-1".into(),
                name: r"\\.\DISPLAY1".into(),
                index: 1,
                is_primary: true,
                bounds: Rect { x: 0.0, y: 0.0, width: 3840.0, height: 2160.0 },
                work_area: Rect { x: 0.0, y: 0.0, width: 3840.0, height: 2088.0 },
                dpi_x: 144,
                dpi_y: 144,
                scale_factor: 1.5,
            },
            DisplayInfo {
                id: "display-2".into(),
                name: r"\\.\DISPLAY2".into(),
                index: 2,
                is_primary: false,
                bounds: Rect { x: 3840.0, y: -82.0, width: 1920.0, height: 1080.0 },
                work_area: Rect { x: 3840.0, y: -82.0, width: 1920.0, height: 1032.0 },
                dpi_x: 96,
                dpi_y: 96,
                scale_factor: 1.0,
            },
        ];

        // Running app with no windows on valid display-1 returns empty Ok(vec![]).
        let empty = list_windows_in(vec![w.clone()], "chrome", Some("display-1"), &displays).unwrap();
        assert!(empty.is_empty());

        // Unknown display returns InvalidArgs.
        let bad_disp = list_windows_in(vec![w.clone()], "chrome", Some("display-9"), &displays).unwrap_err();
        assert_eq!(bad_disp.code, crate::model::ErrorCode::InvalidArgs);

        // Unknown app returns AppNotFound.
        let no_app = list_windows_in(vec![w], "no-such-app", Some("display-1"), &displays).unwrap_err();
        assert_eq!(no_app.code, crate::model::ErrorCode::AppNotFound);
    }

    #[test]
    fn compute_scroll_wheel_delta_scales_to_viewport_page() {
        // 1500x1200 @ 150% -> ~680 CSS px viewport -> ~5.78 notches -> ~694 delta
        let d_hi = compute_scroll_wheel_delta(
            1.0,
            Rect { x: 0.0, y: 0.0, width: 1500.0, height: 1200.0 },
            1.5,
            "down",
        );
        assert!(d_hi > 400 && d_hi < 1200, "unexpected delta {d_hi}");

        // 1000x800 @ 100% -> 680 CSS px viewport -> ~694 delta
        let d_std = compute_scroll_wheel_delta(
            1.0,
            Rect { x: 3840.0, y: 0.0, width: 1000.0, height: 800.0 },
            1.0,
            "down",
        );
        assert_eq!(d_hi, d_std);
    }

    #[test]
    fn live_windows_list_displays_returns_primary_and_valid_bounds() {
        let layout = list_displays().unwrap();
        assert!(!layout.displays.is_empty());
        assert!(layout.displays.iter().any(|d| d.is_primary));
        assert!(layout.virtual_bounds.width > 0.0 && layout.virtual_bounds.height > 0.0);
        for d in &layout.displays {
            assert!(d.bounds.width > 0.0 && d.bounds.height > 0.0);
            assert!(d.scale_factor > 0.0);
        }

        let cap_res = capture_screen(&crate::backend::CaptureScreenParams {
            display: Some("primary".into()),
            max_image_edge: 512,
            image_format: ImageFormat::Jpeg,
            max_image_bytes: 110_000,
            region: None,
            since_image_hash: None,
            only_if_changed: false,
            private_app: None,
        });
        match cap_res {
            Ok(cap) => {
                assert!(!cap.screenshot_base64.is_empty());
                assert!(cap.image_meta.width <= 512 && cap.image_meta.height <= 512);
            }
            Err(e) if unsafe { GetForegroundWindow().0.is_null() } => {
                assert_eq!(e.code, crate::model::ErrorCode::StateUnavailable);
            }
            Err(e) => panic!("capture_screen failed on unlocked desktop: {e:?}"),
        }
    }
}
