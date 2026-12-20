use std::sync::Arc;
use tokio::runtime::Handle;
use waystone_core::AppConfig;
use waystone_mcp::McpGateway;

use crate::gui::WaystoneWindow;

#[derive(Clone)]
pub struct GuiContext {
    pub gateway: Arc<McpGateway>,
    pub rt: Handle,
    pub ui_weak: slint::Weak<WaystoneWindow>,
}

impl GuiContext {
    pub fn show_banner(&self, is_err: bool, msg: impl Into<String>) {
        let msg = msg.into();
        let ui_weak = self.ui_weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = ui_weak.upgrade() {
                crate::gui::helpers::set_banner(&w, is_err, msg);
            }
        });
    }

    pub fn update_config_checked(&self, f: impl FnOnce(&mut AppConfig)) -> bool {
        match self.gateway.update_config(f) {
            Ok(_) => true,
            Err(err) => {
                tracing::error!("Failed to save config: {err}");
                self.show_banner(true, format!("Failed to save config: {err}"));
                false
            }
        }
    }

    pub fn copy_to_clipboard_checked(&self, text: &str, ok_msg: &str) {
        match crate::platform::copy_to_clipboard(text) {
            Ok(()) => self.show_banner(false, ok_msg),
            Err(err) => {
                tracing::warn!("Clipboard copy failed: {err}");
                self.show_banner(true, format!("Clipboard copy failed: {err}"));
            }
        }
    }
}

#[allow(dead_code)]
pub fn run_async_for_ui<F, T, C>(
    rt: &Handle,
    ui_weak: slint::Weak<WaystoneWindow>,
    fut: F,
    on_done: C,
) where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
    C: FnOnce(&WaystoneWindow, T) + Send + 'static,
{
    rt.spawn(async move {
        let res = fut.await;
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = ui_weak.upgrade() {
                on_done(&w, res);
            }
        });
    });
}
