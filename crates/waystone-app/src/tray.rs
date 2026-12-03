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

const WM_TRAY_CALLBACK: u32 = WM_USER + 101;
const TRAY_UID: u32 = 1;

const ID_TRAY_STATUS: usize = 1000;
const ID_TRAY_OPEN: usize = 1001;
const ID_TRAY_TAB_CATALOG: usize = 1010;
const ID_TRAY_TAB_MY_CATALOG: usize = 1011;
const ID_TRAY_TAB_CLIENTS: usize = 1012;
const ID_TRAY_TAB_SKILLS: usize = 1013;
const ID_TRAY_TAB_GATEWAY: usize = 1014;
const ID_TRAY_TAB_SETTINGS: usize = 1015;
const ID_TRAY_TOGGLE_STARTUP: usize = 1020;
const ID_TRAY_TOGGLE_MINIMIZE_TRAY: usize = 1021;
const ID_TRAY_TOGGLE_DARK_MODE: usize = 1022;
const ID_TRAY_OPEN_DATA_DIR: usize = 1030;
const ID_TRAY_QUIT: usize = 1099;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrayMenuState {
    pub port: u16,
    pub launch_on_startup: bool,
    pub minimize_to_tray: bool,
    pub dark_mode: bool,
    pub zh_hk: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    ShowWindow,
    OpenTab(i32),
    ToggleLaunchOnStartup,
    ToggleMinimizeToTray,
    ToggleDarkMode,
    OpenDataFolder,
    QuitApp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TrayMenuEntry {
    Separator,
    Item {
        id: usize,
        label: String,
        checked: bool,
        disabled: bool,
    },
}

type TrayStateProvider = Box<dyn Fn() -> TrayMenuState + Send + Sync>;

pub struct TrayHandle {
    hwnd: Arc<Mutex<Option<isize>>>,
}

impl TrayHandle {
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

fn tr(zh_hk: bool, en: &str, hk: &str) -> String {
    if zh_hk {
        hk.to_string()
    } else {
        en.to_string()
    }
}

fn build_tray_menu_items(state: &TrayMenuState) -> Vec<TrayMenuEntry> {
    let zh = state.zh_hk;
    vec![
        TrayMenuEntry::Item {
            id: ID_TRAY_STATUS,
            label: if zh {
                format!("Waystone 閘道 (127.0.0.1:{})", state.port)
            } else {
                format!("Waystone Gateway (127.0.0.1:{})", state.port)
            },
            checked: false,
            disabled: true,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_OPEN,
            label: tr(zh, "Open Waystone", "開啟 Waystone"),
            checked: false,
            disabled: false,
        },
        TrayMenuEntry::Separator,
        TrayMenuEntry::Item {
            id: ID_TRAY_TAB_CATALOG,
            label: tr(zh, "Catalog", "伺服器目錄"),
            checked: false,
            disabled: false,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_TAB_MY_CATALOG,
            label: tr(zh, "My Catalog", "我的目錄"),
            checked: false,
            disabled: false,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_TAB_CLIENTS,
            label: tr(zh, "Clients", "AI 客戶端"),
            checked: false,
            disabled: false,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_TAB_SKILLS,
            label: tr(zh, "Skills", "技能庫"),
            checked: false,
            disabled: false,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_TAB_GATEWAY,
            label: tr(zh, "Gateway & Activity", "閘道與活動記錄"),
            checked: false,
            disabled: false,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_TAB_SETTINGS,
            label: tr(zh, "Settings", "設定"),
            checked: false,
            disabled: false,
        },
        TrayMenuEntry::Separator,
        TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_STARTUP,
            label: tr(zh, "Start with Windows", "隨 Windows 開機啟動"),
            checked: state.launch_on_startup,
            disabled: false,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_MINIMIZE_TRAY,
            label: tr(zh, "Minimize to System Tray", "最小化至系統匣"),
            checked: state.minimize_to_tray,
            disabled: false,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_DARK_MODE,
            label: tr(zh, "Dark Mode", "深色模式"),
            checked: state.dark_mode,
            disabled: false,
        },
        TrayMenuEntry::Separator,
        TrayMenuEntry::Item {
            id: ID_TRAY_OPEN_DATA_DIR,
            label: tr(zh, "Open Data Folder", "開啟資料夾"),
            checked: false,
            disabled: false,
        },
        TrayMenuEntry::Separator,
        TrayMenuEntry::Item {
            id: ID_TRAY_QUIT,
            label: tr(zh, "Quit Waystone", "結束 Waystone"),
            checked: false,
            disabled: false,
        },
    ]
}

fn command_id_to_event(cmd_id: usize) -> Option<TrayEvent> {
    match cmd_id {
        ID_TRAY_OPEN => Some(TrayEvent::ShowWindow),
        ID_TRAY_TAB_CATALOG => Some(TrayEvent::OpenTab(0)),
        ID_TRAY_TAB_MY_CATALOG => Some(TrayEvent::OpenTab(1)),
        ID_TRAY_TAB_CLIENTS => Some(TrayEvent::OpenTab(2)),
        ID_TRAY_TAB_SKILLS => Some(TrayEvent::OpenTab(3)),
        ID_TRAY_TAB_GATEWAY => Some(TrayEvent::OpenTab(4)),
        ID_TRAY_TAB_SETTINGS => Some(TrayEvent::OpenTab(5)),
        ID_TRAY_TOGGLE_STARTUP => Some(TrayEvent::ToggleLaunchOnStartup),
        ID_TRAY_TOGGLE_MINIMIZE_TRAY => Some(TrayEvent::ToggleMinimizeToTray),
        ID_TRAY_TOGGLE_DARK_MODE => Some(TrayEvent::ToggleDarkMode),
        ID_TRAY_OPEN_DATA_DIR => Some(TrayEvent::OpenDataFolder),
        ID_TRAY_QUIT => Some(TrayEvent::QuitApp),
        _ => None,
    }
}

/// Starts a tiny native Win32 hidden window + System Tray icon on a dedicated thread.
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
            while GetMessageW(&mut msg, None, 0, 0).into() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = DestroyWindow(hwnd);
        });

    TrayHandle { hwnd: hwnd_holder }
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
            if ev == WM_LBUTTONUP || ev == WM_RBUTTONUP {
                show_tray_popup_menu(hwnd);
            } else if ev == WM_LBUTTONDBLCLK {
                send_tray_event(TrayEvent::ShowWindow);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = wparam.0 & 0xFFFF;
            if let Some(ev) = command_id_to_event(cmd_id) {
                send_tray_event(ev);
                if matches!(ev, TrayEvent::QuitApp) {
                    PostQuitMessage(0);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_id_to_event_maps_all_menu_commands() {
        assert_eq!(command_id_to_event(ID_TRAY_STATUS), None);
        assert_eq!(command_id_to_event(9999), None);
        assert_eq!(command_id_to_event(ID_TRAY_OPEN), Some(TrayEvent::ShowWindow));
        assert_eq!(
            command_id_to_event(ID_TRAY_TAB_CATALOG),
            Some(TrayEvent::OpenTab(0))
        );
        assert_eq!(
            command_id_to_event(ID_TRAY_TAB_MY_CATALOG),
            Some(TrayEvent::OpenTab(1))
        );
        assert_eq!(
            command_id_to_event(ID_TRAY_TAB_CLIENTS),
            Some(TrayEvent::OpenTab(2))
        );
        assert_eq!(
            command_id_to_event(ID_TRAY_TAB_SKILLS),
            Some(TrayEvent::OpenTab(3))
        );
        assert_eq!(
            command_id_to_event(ID_TRAY_TAB_GATEWAY),
            Some(TrayEvent::OpenTab(4))
        );
        assert_eq!(
            command_id_to_event(ID_TRAY_TAB_SETTINGS),
            Some(TrayEvent::OpenTab(5))
        );
        assert_eq!(
            command_id_to_event(ID_TRAY_TOGGLE_STARTUP),
            Some(TrayEvent::ToggleLaunchOnStartup)
        );
        assert_eq!(
            command_id_to_event(ID_TRAY_TOGGLE_MINIMIZE_TRAY),
            Some(TrayEvent::ToggleMinimizeToTray)
        );
        assert_eq!(
            command_id_to_event(ID_TRAY_TOGGLE_DARK_MODE),
            Some(TrayEvent::ToggleDarkMode)
        );
        assert_eq!(command_id_to_event(1023), None);
        assert_eq!(
            command_id_to_event(ID_TRAY_OPEN_DATA_DIR),
            Some(TrayEvent::OpenDataFolder)
        );
        assert_eq!(command_id_to_event(ID_TRAY_QUIT), Some(TrayEvent::QuitApp));
    }

    #[test]
    fn build_tray_menu_items_reflects_live_state_and_port() {
        let state = TrayMenuState {
            port: 47255,
            launch_on_startup: true,
            minimize_to_tray: false,
            dark_mode: true,
            zh_hk: false,
        };
        let items = build_tray_menu_items(&state);

        assert_eq!(
            items.first(),
            Some(&TrayMenuEntry::Item {
                id: ID_TRAY_STATUS,
                label: "Waystone Gateway (127.0.0.1:47255)".to_string(),
                checked: false,
                disabled: true,
            })
        );
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_STARTUP,
            label: "Start with Windows".to_string(),
            checked: true,
            disabled: false,
        }));
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_MINIMIZE_TRAY,
            label: "Minimize to System Tray".to_string(),
            checked: false,
            disabled: false,
        }));
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_DARK_MODE,
            label: "Dark Mode".to_string(),
            checked: true,
            disabled: false,
        }));
        assert!(!items.iter().any(|e| matches!(
            e,
            TrayMenuEntry::Item { label, .. } if label.contains("繁體中文")
        )));
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TAB_SETTINGS,
            label: "Settings".to_string(),
            checked: false,
            disabled: false,
        }));
        assert_eq!(
            items.last(),
            Some(&TrayMenuEntry::Item {
                id: ID_TRAY_QUIT,
                label: "Quit Waystone".to_string(),
                checked: false,
                disabled: false,
            })
        );
    }

    #[test]
    fn build_tray_menu_items_supports_zh_hk_localization() {
        let state = TrayMenuState {
            port: 47200,
            launch_on_startup: false,
            minimize_to_tray: true,
            dark_mode: false,
            zh_hk: true,
        };
        let items = build_tray_menu_items(&state);

        assert_eq!(
            items.first(),
            Some(&TrayMenuEntry::Item {
                id: ID_TRAY_STATUS,
                label: "Waystone 閘道 (127.0.0.1:47200)".to_string(),
                checked: false,
                disabled: true,
            })
        );
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_OPEN,
            label: "開啟 Waystone".to_string(),
            checked: false,
            disabled: false,
        }));
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TAB_CATALOG,
            label: "伺服器目錄".to_string(),
            checked: false,
            disabled: false,
        }));
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TAB_SKILLS,
            label: "技能庫".to_string(),
            checked: false,
            disabled: false,
        }));
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_STARTUP,
            label: "隨 Windows 開機啟動".to_string(),
            checked: false,
            disabled: false,
        }));
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_MINIMIZE_TRAY,
            label: "最小化至系統匣".to_string(),
            checked: true,
            disabled: false,
        }));
        assert!(!items.iter().any(|e| matches!(
            e,
            TrayMenuEntry::Item { label, .. } if label.contains("繁體中文")
        )));
        assert_eq!(
            items.last(),
            Some(&TrayMenuEntry::Item {
                id: ID_TRAY_QUIT,
                label: "結束 Waystone".to_string(),
                checked: false,
                disabled: false,
            })
        );
    }
}
