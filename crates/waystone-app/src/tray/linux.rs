use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use super::{build_tray_menu_items, command_id_to_event, TrayEvent, TrayMenuEntry, TrayMenuState};

/// Thread-safe handle wrapping the Linux StatusNotifierItem (`ksni`) tray lifetime.
pub struct TrayHandle {
    handle: Mutex<Option<ksni::blocking::Handle<WaystoneLinuxTray>>>,
}

impl TrayHandle {
    pub fn refresh(&self) {
        if let Ok(guard) = self.handle.lock() {
            if let Some(ref h) = *guard {
                let _ = h.update(|_| {});
            }
        }
    }

    pub fn remove(&self) {
        if let Ok(mut guard) = self.handle.lock() {
            if let Some(h) = guard.take() {
                h.shutdown();
            }
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.remove();
    }
}

struct WaystoneLinuxTray {
    tx: Sender<TrayEvent>,
    state_provider: Arc<dyn Fn() -> TrayMenuState + Send + Sync>,
    icon: Vec<ksni::Icon>,
}

impl ksni::Tray for WaystoneLinuxTray {
    fn id(&self) -> String {
        "com.waystone.gateway".into()
    }

    fn title(&self) -> String {
        "Waystone".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayEvent::ShowWindow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, MenuItem, StandardItem};

        let state = (self.state_provider)();
        build_tray_menu_items(&state)
            .into_iter()
            .map(|entry| match entry {
                TrayMenuEntry::Separator => MenuItem::Separator,
                TrayMenuEntry::Item {
                    id,
                    label,
                    checked,
                    disabled,
                } => {
                    if id == super::ID_TRAY_TOGGLE_STARTUP
                        || id == super::ID_TRAY_TOGGLE_MINIMIZE_TRAY
                        || id == super::ID_TRAY_TOGGLE_DARK_MODE
                    {
                        CheckmarkItem {
                            label,
                            enabled: !disabled,
                            checked,
                            activate: Box::new(move |this: &mut Self| {
                                if let Some(ev) = command_id_to_event(id) {
                                    let _ = this.tx.send(ev);
                                }
                            }),
                            ..Default::default()
                        }
                        .into()
                    } else {
                        StandardItem {
                            label,
                            enabled: !disabled,
                            activate: Box::new(move |this: &mut Self| {
                                if let Some(ev) = command_id_to_event(id) {
                                    let _ = this.tx.send(ev);
                                }
                            }),
                            ..Default::default()
                        }
                        .into()
                    }
                }
            })
            .collect()
    }
}

fn decode_tray_icon() -> Vec<ksni::Icon> {
    let png_bytes: &[u8] = include_bytes!("../../../../assets/icon.png");
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let Ok(mut reader) = decoder.read_info() else {
        return Vec::new();
    };
    let Some(buf_size) = reader.output_buffer_size() else {
        return Vec::new();
    };
    let mut buf = vec![0u8; buf_size];
    let Ok(info) = reader.next_frame(&mut buf) else {
        return Vec::new();
    };
    let src = &buf[..info.buffer_size()];
    // ksni::Icon expects ARGB32 in network byte order (big-endian: [A, R, G, B]).
    let data = match info.color_type {
        png::ColorType::Rgba => {
            let mut out = Vec::with_capacity(src.len());
            for &[r, g, b, a] in src.as_chunks::<4>().0 {
                out.extend_from_slice(&[a, r, g, b]);
            }
            out
        }
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((src.len() / 3) * 4);
            for &[r, g, b] in src.as_chunks::<3>().0 {
                out.extend_from_slice(&[255, r, g, b]);
            }
            out
        }
        _ => return Vec::new(),
    };
    vec![ksni::Icon {
        width: info.width as i32,
        height: info.height as i32,
        data,
    }]
}

/// Initializes a Linux StatusNotifierItem (`ksni`) tray icon + menu.
/// Degrades gracefully to a no-op handle on headless systems without D-Bus/SNI.
pub fn spawn_linux_tray(
    tx: Sender<TrayEvent>,
    state_provider: impl Fn() -> TrayMenuState + Send + Sync + 'static,
) -> TrayHandle {
    use ksni::blocking::TrayMethods;

    let tray = WaystoneLinuxTray {
        tx,
        state_provider: Arc::new(state_provider),
        icon: decode_tray_icon(),
    };

    let handle = match tray.spawn() {
        Ok(h) => Some(h),
        Err(err) => {
            tracing::warn!("Linux system tray unavailable (StatusNotifierItem/D-Bus): {err}");
            None
        }
    };

    TrayHandle {
        handle: Mutex::new(handle),
    }
}
