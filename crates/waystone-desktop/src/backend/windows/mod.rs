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
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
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
    CUIAutomation, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
    ExpandCollapseState_PartiallyExpanded, IUIAutomation, IUIAutomationCacheRequest,
    IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationRangeValuePattern,
    IUIAutomationScrollItemPattern, IUIAutomationScrollPattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTextPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern,
    ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
    ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, TreeScope, TreeScope_Children,
    TreeScope_Descendants, TreeScope_Element, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HasKeyboardFocusPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId, UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsLegacyIAccessiblePatternAvailablePropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId, UIA_IsRangeValuePatternAvailablePropertyId,
    UIA_IsScrollItemPatternAvailablePropertyId, UIA_IsScrollPatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId,
    UIA_NativeWindowHandlePropertyId, UIA_ProcessIdPropertyId, UIA_RangeValuePatternId,
    UIA_RuntimeIdPropertyId, UIA_ScrollItemPatternId, UIA_ScrollPatternId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_TextPatternId,
    UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId, UIA_ValueIsReadOnlyPropertyId,
    UIA_ValuePatternId, UIA_ValueValuePropertyId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, MapVirtualKeyW, SendInput, VkKeyScanExW, INPUT, INPUT_0,
    INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL,
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RETURN, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SHIFT, VK_TAB, VK_BACK,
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
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WHEEL_DELTA, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN,
    WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::backend::{
    AnnotateAction, AnnotateParams, ClickParams, DesktopConfig, DragParams, ElementAtPointParams,
    FocusWindowParams, FocusedElementParams, GetStateParams, HoverParams, PressKeyParams,
    QueryParams, QueryResult, ScrollParams, SecondaryActionParams, SetValueParams, TypeTextParams,
};
use crate::image_enc::{
    capture_slice_to_encoded_image, capture_slice_to_encoded_image_with_som,
    capture_to_encoded_image, patch_cell_matches, ImageFormat, SomOverlayContext,
};
use crate::keys::{parse_key_spec, to_windows_vk, KeyCode, Modifier};
use crate::model::{
    compute_ax_delta_summary, compute_ax_diff_tree, compute_logical_element_id,
    format_element_line, hash_tree_text, is_interactive_or_stateful, is_prunable_wrapper,
    is_redundant_child_text, limit_text, name_digest, redact_secrets_in_text, ActionReceipt,
    AppInfo, AppSnapshot, CoordSpace, DeliveryStatus, DesktopError, DisplayInfo, DisplayLayout,
    ElementAtPointResult, ElementRecord, FocusedElementResult, ImageMeta, Rect, TextLimit,
    WindowInfo,
};
use crate::overlay_render::ResolvedAnnotation;
use crate::safety::{self, ArbiterDecision, InputArbiter, UserEvent, UserEventKind, EVENT_TAG};
use crate::session::{
    resolve_point_to_screen, resolve_region_to_local_pixels, CachedAppState, SessionStore,
};

const MAX_UIA_RAW_NODES: usize = 3000;

mod capture;
mod com;
mod hooks;
mod input;
mod overlay;
mod uia;
mod wgc;
mod win_events;
mod window_enum;

use capture::*;
use com::*;
use hooks::HeldModifiersGuard;
use input::*;
use uia::*;
use window_enum::*;

pub use capture::{capture_screen, get_app_state};
pub use com::release_worker_com;
pub use hooks::ScopedInputMonitor;
pub use input::{click, clipboard_op, drag, focus_window, hover, manage_window, move_window, perform_secondary_action, press_key, scroll, set_value, type_text};
pub use overlay::{annotate_screen, clear_overlays};
pub use uia::{element_at_point, get_focused_element, query_elements};
pub use win_events::ensure_win_event_watcher;
pub use window_enum::{check_window_alive, list_apps, list_displays, list_windows};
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
            is_elevated: false,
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
                expand_state: None,
                is_selected: None,
                is_read_only: None,
                is_offscreen: false,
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
    fn modifier_family_and_dwm_frame_compensation_work() {
        // H2: VK_LCONTROL matches VK_CONTROL/VK_LCONTROL/VK_RCONTROL family, not Shift/Alt
        assert!(modifier_family_matches(&[VK_LCONTROL], VK_CONTROL));
        assert!(modifier_family_matches(&[VK_LCONTROL], VK_RCONTROL));
        assert!(!modifier_family_matches(&[VK_LCONTROL], VK_LSHIFT));
        assert!(modifier_family_matches(&[VK_LSHIFT], VK_SHIFT));
        assert!(modifier_family_matches(&[VK_LMENU], VK_MENU));

        // H5a/b: 150% DPI window with 11px left/right/bottom DWM invisible shadow
        let outer_150 = Rect { x: 289.0, y: 200.0, width: 822.0, height: 611.0 };
        let vis_150 = Rect { x: 300.0, y: 200.0, width: 800.0, height: 600.0 };
        assert_eq!(
            compensate_dwm_frame_rect(300, 200, 800, 600, outer_150, vis_150),
            (289, 200, 822, 611)
        );
        // 100% DPI window with 7px left/right/bottom shadow
        let outer_100 = Rect { x: 3933.0, y: 18.0, width: 814.0, height: 607.0 };
        let vis_100 = Rect { x: 3940.0, y: 18.0, width: 800.0, height: 600.0 };
        assert_eq!(
            compensate_dwm_frame_rect(3940, 18, 800, 600, outer_100, vis_100),
            (3933, 18, 814, 607)
        );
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

        let store = SessionStore::new();
        let cap_res = capture_screen(
            &crate::backend::CaptureScreenParams {
                display: Some("primary".into()),
                max_image_edge: 512,
                image_format: ImageFormat::Jpeg,
                max_image_bytes: 110_000,
                region: None,
                region_spec: None,
                since_image_hash: None,
                only_if_changed: false,
                private_app: None,
            },
            &store,
        );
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

    #[test]
    fn compute_range_step_supports_fractional_sliders_and_clamps_to_bounds() {
        // Fractional slider [0.0, 1.0] with small_change = 0.05
        let up = compute_range_step(0.25, 0.05, Some(0.0), Some(1.0), true);
        assert!((up - 0.30).abs() < 1e-9, "got {up}");
        let down = compute_range_step(0.25, 0.05, Some(0.0), Some(1.0), false);
        assert!((down - 0.20).abs() < 1e-9, "got {down}");

        // Clamping at upper and lower bounds
        assert_eq!(compute_range_step(0.98, 0.05, Some(0.0), Some(1.0), true), 1.0);
        assert_eq!(compute_range_step(0.02, 0.05, Some(0.0), Some(1.0), false), 0.0);

        // Zero/invalid small_change falls back to 1.0 and still clamps to [min, max]
        assert_eq!(compute_range_step(0.5, 0.0, Some(0.0), Some(1.0), true), 1.0);
        assert_eq!(compute_range_step(5.0, 0.0, Some(0.0), Some(10.0), true), 6.0);
    }

    #[test]
    fn preview_for_error_redacts_secrets_and_geometry_helpers_do_not_overflow() {
        let redacted = preview_for_error("Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig");
        assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9"));

        let redacted_key = preview_for_error("token sk-proj-abcdef1234567890abcdef1234567890");
        assert!(!redacted_key.contains("sk-proj-abcdef"));

        // Extreme i32 inputs must not panic/overflow
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let _ = compensate_dwm_frame_rect(i32::MAX, i32::MIN, i32::MAX, i32::MAX, rect, rect);
        let (ax, ay) = map_virtual_screen_point(i32::MAX, i32::MIN, i32::MIN, i32::MAX, 1920, 1080);
        assert!((0..=65535).contains(&ax));
        assert!((0..=65535).contains(&ay));
    }

    #[test]
    fn scoped_input_monitor_supports_nesting_and_double_esc_latches_kill_switch() {
        let latch = Arc::new(AtomicBool::new(false));
        let mut outer = ScopedInputMonitor::start_with_kill_latch(Some(Arc::clone(&latch)))
            .expect("outer monitor");
        {
            let inner = ScopedInputMonitor::start_with_kill_latch(None).expect("inner monitor");
            drop(inner);
        }
        // After dropping the inner monitor, the outer monitor must STILL receive events!
        hooks::forward_hook_event(UserEvent {
            kind: UserEventKind::KeyDown { escape: true },
            tag: 0,
            t_ms: 100,
        });
        hooks::forward_hook_event(UserEvent {
            kind: UserEventKind::KeyDown { escape: true },
            tag: 0,
            t_ms: 250,
        });
        let err = outer.check_user_takeover().unwrap_err();
        assert!(err.message.contains("Emergency stop"), "unexpected: {}", err.message);
        assert!(latch.load(Ordering::Acquire), "KillAll must set kill_latched!");
        drop(outer);
    }
}
