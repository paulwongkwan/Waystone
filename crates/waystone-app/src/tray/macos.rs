use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use super::{build_tray_menu_items, command_id_to_event, TrayEvent, TrayMenuEntry, TrayMenuState};

thread_local! {
    static MACOS_TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

/// Thread-safe handle wrapping macOS NSStatusBar lifetime.
pub struct TrayHandle {
    removed: Arc<AtomicBool>,
}

impl TrayHandle {
    pub fn remove(&self) {
        if !self.removed.swap(true, Ordering::Relaxed) {
            let _ = slint::invoke_from_event_loop(|| {
                MACOS_TRAY.with(|cell| {
                    cell.borrow_mut().take();
                });
            });
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.remove();
    }
}

fn decode_tray_icon() -> Option<Icon> {
    let png_bytes: &[u8] = include_bytes!("../../../../assets/icon.png");
    let decoder = png::Decoder::new(png_bytes);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => {
            let src = &buf[..info.buffer_size()];
            let mut out = Vec::with_capacity((src.len() / 3) * 4);
            for chunk in src.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        _ => return None,
    };
    Icon::from_rgba(rgba, info.width, info.height).ok()
}

/// Initializes a native macOS `NSStatusBar` icon + menu on the main thread.
pub fn spawn_macos_tray(
    tx: Sender<TrayEvent>,
    state_provider: impl Fn() -> TrayMenuState + Send + Sync + 'static,
) -> TrayHandle {
    let state = state_provider();
    let menu = Menu::new();

    for entry in build_tray_menu_items(&state) {
        match entry {
            TrayMenuEntry::Separator => {
                let _ = menu.append(&PredefinedMenuItem::separator());
            }
            TrayMenuEntry::Item {
                id,
                label,
                checked,
                disabled,
            } => {
                let menu_id = MenuId::new(id.to_string());
                if id == super::ID_TRAY_TOGGLE_STARTUP
                    || id == super::ID_TRAY_TOGGLE_MINIMIZE_TRAY
                    || id == super::ID_TRAY_TOGGLE_DARK_MODE
                {
                    let item = CheckMenuItem::with_id(menu_id, label, !disabled, checked, None);
                    let _ = menu.append(&item);
                } else {
                    let item = MenuItem::with_id(menu_id, label, !disabled, None);
                    let _ = menu.append(&item);
                }
            }
        }
    }

    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Waystone — Skill & MCP Gateway");
    if let Some(icon) = decode_tray_icon() {
        builder = builder.with_icon(icon);
    }
    if let Ok(tray) = builder.build() {
        MACOS_TRAY.with(|cell| {
            *cell.borrow_mut() = Some(tray);
        });
    }

    let removed = Arc::new(AtomicBool::new(false));
    let removed_bg = Arc::clone(&removed);
    let _ = std::thread::Builder::new()
        .name("waystone-macos-tray-events".into())
        .spawn(move || {
            let rx = MenuEvent::receiver();
            while !removed_bg.load(Ordering::Relaxed) {
                if let Ok(ev) = rx.recv_timeout(std::time::Duration::from_millis(250)) {
                    if let Ok(id_num) = ev.id().0.parse::<usize>() {
                        if let Some(tray_ev) = command_id_to_event(id_num) {
                            let quit = matches!(tray_ev, TrayEvent::QuitApp);
                            let _ = tx.send(tray_ev);
                            if quit {
                                break;
                            }
                        }
                    }
                }
            }
        });

    TrayHandle { removed }
}
