use std::sync::mpsc::Sender;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, TrackPopupMenu, TranslateMessage, CW_USEDEFAULT, IDI_APPLICATION,
    MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_USER, WNDCLASSW,
};

const WM_TRAY_CALLBACK: u32 = WM_USER + 101;
const ID_TRAY_SHOW: usize = 1001;
const ID_TRAY_QUIT: usize = 1002;
const TRAY_UID: u32 = 1;

#[derive(Debug, Clone, Copy)]
pub enum TrayEvent {
    ShowWindow,
    QuitApp,
}

static mut TRAY_TX: Option<Sender<TrayEvent>> = None;

/// Starts a tiny native Win32 hidden window + System Tray icon on a dedicated thread.
pub fn spawn_windows_tray(tx: Sender<TrayEvent>) {
    std::thread::Builder::new()
        .name("waystone-tray".into())
        .spawn(move || unsafe {
            TRAY_TX = Some(tx);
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

            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: TRAY_UID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_CALLBACK,
                hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                ..Default::default()
            };
            let tip: Vec<u16> = "Waystone — Skill & MCP Gateway\0".encode_utf16().collect();
            let len = tip.len().min(nid.szTip.len());
            nid.szTip[..len].copy_from_slice(&tip[..len]);

            let _ = Shell_NotifyIconW(NIM_ADD, &nid);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).into() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = DestroyWindow(hwnd);
        })
        .ok();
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
            if ev == WM_LBUTTONDBLCLK {
                if let Some(ref tx) = TRAY_TX {
                    let _ = tx.send(TrayEvent::ShowWindow);
                }
            } else if ev == WM_RBUTTONUP {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                if let Ok(menu) = CreatePopupMenu() {
                    let show_lbl: Vec<u16> = "Open Waystone\0".encode_utf16().collect();
                    let quit_lbl: Vec<u16> = "Quit Waystone\0".encode_utf16().collect();
                    let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_SHOW, PCWSTR(show_lbl.as_ptr()));
                    let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_QUIT, PCWSTR(quit_lbl.as_ptr()));
                    let _ = SetForegroundWindow(hwnd);
                    let _ = TrackPopupMenu(
                        menu,
                        TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        None,
                    );
                    let _ = DestroyMenu(menu);
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = wparam.0 & 0xFFFF;
            if cmd_id == ID_TRAY_SHOW {
                if let Some(ref tx) = TRAY_TX {
                    let _ = tx.send(TrayEvent::ShowWindow);
                }
            } else if cmd_id == ID_TRAY_QUIT {
                if let Some(ref tx) = TRAY_TX {
                    let _ = tx.send(TrayEvent::QuitApp);
                }
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
