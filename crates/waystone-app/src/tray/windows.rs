use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, LoadImageW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenu,
    TranslateMessage, CW_USEDEFAULT, HICON, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED,
    MENU_ITEM_FLAGS, MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
    WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_USER,
    WNDCLASSW,
};

use super::{
    build_tray_menu_items, command_id_to_event, TrayEvent, TrayMenuEntry, TrayMenuState,
    ID_TRAY_OPEN,
};

const WM_TRAY_CALLBACK: u32 = WM_USER + 101;
const TRAY_UID: u32 = 1;

type TrayStateProvider = Box<dyn Fn() -> TrayMenuState + Send + Sync>;

pub struct TrayHandle {
    hwnd: Arc<Mutex<Option<isize>>>,
}

impl TrayHandle {
    pub fn refresh(&self) {}

    pub fn remove(&self) {
        if let Ok(mut guard) = self.hwnd.lock() {
            if let Some(raw) = guard.take() {
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.remove();
    }
}

static TRAY_TX: OnceLock<Mutex<Option<Sender<TrayEvent>>>> = OnceLock::new();
static TRAY_STATE: OnceLock<Mutex<Option<TrayStateProvider>>> = OnceLock::new();

fn send_tray_event(ev: TrayEvent) {
    if let Some(lock) = TRAY_TX.get() {
        if let Ok(guard) = lock.lock() {
            if let Some(ref tx) = *guard {
                let _ = tx.send(ev);
            }
        }
    }
}

fn current_tray_state() -> TrayMenuState {
    if let Some(lock) = TRAY_STATE.get() {
        if let Ok(guard) = lock.lock() {
            if let Some(ref provider) = *guard {
                return provider();
            }
        }
    }
    TrayMenuState::default()
}

/// Starts a native Win32 hidden window + System Tray icon on a dedicated thread.
pub fn spawn_windows_tray(
    tx: Sender<TrayEvent>,
    state_provider: impl Fn() -> TrayMenuState + Send + Sync + 'static,
) -> TrayHandle {
    let cell = TRAY_TX.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some(tx);
    }
    let state_cell = TRAY_STATE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = state_cell.lock() {
        *guard = Some(Box::new(state_provider));
    }
    let hwnd_holder = Arc::new(Mutex::new(None));
    let hwnd_clone = Arc::clone(&hwnd_holder);

    let _ = std::thread::Builder::new()
        .name("waystone-tray".into())
        .spawn(move || unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class_name: Vec<u16> = "WaystoneTrayWindow\0".encode_utf16().collect();

            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WINDOW_STYLE::default(),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                0,
                0,
                None,
                None,
                hinst,
                None,
            );
            let Ok(hwnd) = hwnd else {
                return;
            };

            if let Ok(mut guard) = hwnd_clone.lock() {
                *guard = Some(hwnd.0 as isize);
            }

            // Load embedded icon resource ID 1 (set by winresource in build.rs)
            let hicon = LoadImageW(
                hinst,
                PCWSTR(std::ptr::without_provenance::<u16>(1)),
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE | LR_SHARED,
            )
            .map(|h| HICON(h.0))
            .unwrap_or_else(|_| LoadIconW(None, IDI_APPLICATION).unwrap_or_default());

            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: TRAY_UID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_CALLBACK,
                hIcon: hicon,
                ..Default::default()
            };
            let tip: Vec<u16> = "Waystone — Skill & MCP Gateway\0".encode_utf16().collect();
            let len = tip.len().min(nid.szTip.len());
            nid.szTip[..len].copy_from_slice(&tip[..len]);

            let _ = Shell_NotifyIconW(NIM_ADD, &nid);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            delete_tray_icon(hwnd);
            let _ = DestroyWindow(hwnd);
        });

    TrayHandle { hwnd: hwnd_holder }
}

unsafe fn delete_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        ..Default::default()
    };
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_tray_popup_menu(hwnd: HWND) {
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let state = current_tray_state();
    let items = build_tray_menu_items(&state);

    if let Ok(menu) = CreatePopupMenu() {
        for entry in items {
            match entry {
                TrayMenuEntry::Separator => {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                }
                TrayMenuEntry::Item {
                    id,
                    label,
                    checked,
                    disabled,
                } => {
                    let mut flags = MF_STRING;
                    if disabled {
                        flags |= MF_GRAYED;
                    } else {
                        flags |= MENU_ITEM_FLAGS(0);
                    }
                    flags |= if checked { MF_CHECKED } else { MF_UNCHECKED };
                    let wide: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
                    let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
                }
            }
        }
        let _ = SetMenuDefaultItem(menu, ID_TRAY_OPEN as u32, 0);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_CALLBACK => {
            let ev = lparam.0 as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                send_tray_event(TrayEvent::ShowWindow);
            } else if ev == WM_RBUTTONUP {
                show_tray_popup_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = wparam.0 & 0xFFFF;
            if let Some(ev) = command_id_to_event(cmd_id) {
                send_tray_event(ev);
                if matches!(ev, TrayEvent::QuitApp) {
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            delete_tray_icon(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
