use std::sync::mpsc::Sender;

#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
mod linux;

pub(crate) const ID_TRAY_STATUS: usize = 1000;
pub(crate) const ID_TRAY_OPEN: usize = 1001;
pub(crate) const ID_TRAY_TAB_CATALOG: usize = 1010;
pub(crate) const ID_TRAY_TAB_MY_CATALOG: usize = 1011;
pub(crate) const ID_TRAY_TAB_CLIENTS: usize = 1012;
pub(crate) const ID_TRAY_TAB_SKILLS: usize = 1013;
pub(crate) const ID_TRAY_TAB_GATEWAY: usize = 1014;
pub(crate) const ID_TRAY_TAB_SETTINGS: usize = 1015;
pub(crate) const ID_TRAY_TOGGLE_STARTUP: usize = 1020;
pub(crate) const ID_TRAY_TOGGLE_MINIMIZE_TRAY: usize = 1021;
pub(crate) const ID_TRAY_TOGGLE_DARK_MODE: usize = 1022;
pub(crate) const ID_TRAY_OPEN_DATA_DIR: usize = 1030;
pub(crate) const ID_TRAY_QUIT: usize = 1099;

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
pub(crate) enum TrayMenuEntry {
    Separator,
    Item {
        id: usize,
        label: String,
        checked: bool,
        disabled: bool,
    },
}

fn tr(zh_hk: bool, en: &str, hk: &str) -> String {
    if zh_hk {
        hk.to_string()
    } else {
        en.to_string()
    }
}

pub(crate) fn build_tray_menu_items(state: &TrayMenuState) -> Vec<TrayMenuEntry> {
    let zh = state.zh_hk;
    let startup_label = if cfg!(target_os = "macos") {
        tr(zh, "Start on macOS Login", "登入 macOS 時自動啟動")
    } else if cfg!(target_os = "linux") {
        tr(zh, "Start on Linux Login", "登入 Linux 時自動啟動")
    } else {
        tr(zh, "Start with Windows", "隨 Windows 開機啟動")
    };
    let minimize_label = if cfg!(target_os = "macos") {
        tr(zh, "Keep in Menu Bar", "關閉視窗時保留於選單列")
    } else {
        tr(zh, "Minimize to System Tray", "最小化至系統匣")
    };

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
            label: tr(zh, "Catalog", "外掛目錄"),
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
            label: startup_label,
            checked: state.launch_on_startup,
            disabled: false,
        },
        TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_MINIMIZE_TRAY,
            label: minimize_label,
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

pub(crate) fn command_id_to_event(cmd_id: usize) -> Option<TrayEvent> {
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

#[cfg(windows)]
pub use windows::TrayHandle;

#[cfg(windows)]
pub fn spawn_system_tray(
    tx: Sender<TrayEvent>,
    state_provider: impl Fn() -> TrayMenuState + Send + Sync + 'static,
) -> TrayHandle {
    windows::spawn_windows_tray(tx, state_provider)
}

#[cfg(target_os = "macos")]
pub use macos::TrayHandle;

#[cfg(target_os = "macos")]
pub fn spawn_system_tray(
    tx: Sender<TrayEvent>,
    state_provider: impl Fn() -> TrayMenuState + Send + Sync + 'static,
) -> TrayHandle {
    macos::spawn_macos_tray(tx, state_provider)
}

#[cfg(target_os = "linux")]
pub use linux::TrayHandle;

#[cfg(target_os = "linux")]
pub fn spawn_system_tray(
    tx: Sender<TrayEvent>,
    state_provider: impl Fn() -> TrayMenuState + Send + Sync + 'static,
) -> TrayHandle {
    linux::spawn_linux_tray(tx, state_provider)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub struct TrayHandle;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
impl TrayHandle {
    pub fn refresh(&self) {}
    pub fn remove(&self) {}
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn spawn_system_tray(
    _tx: Sender<TrayEvent>,
    _state_provider: impl Fn() -> TrayMenuState + Send + Sync + 'static,
) -> TrayHandle {
    TrayHandle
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
            port: 18964,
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
                label: "Waystone Gateway (127.0.0.1:18964)".to_string(),
                checked: false,
                disabled: true,
            })
        );
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TOGGLE_DARK_MODE,
            label: "Dark Mode".to_string(),
            checked: true,
            disabled: false,
        }));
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
            port: 18964,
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
                label: "Waystone 閘道 (127.0.0.1:18964)".to_string(),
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
            label: "外掛目錄".to_string(),
            checked: false,
            disabled: false,
        }));
        assert!(items.contains(&TrayMenuEntry::Item {
            id: ID_TRAY_TAB_SKILLS,
            label: "技能庫".to_string(),
            checked: false,
            disabled: false,
        }));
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
