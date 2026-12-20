pub mod atspi_core;
pub mod backend;
pub mod image_enc;
pub mod jpeg_enc;
pub mod keys;
pub mod model;
pub mod ocr;
pub mod overlay_render;
pub mod safety;
pub mod session;
pub mod tools;

use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub use backend::DesktopConfig;
pub use model::{ActionTraceEntry, DesktopContent, DesktopToolDef, DesktopToolResult};
use session::SessionStore;

pub const PLUGIN_ID: &str = "desktop-pilot";

/// Native in-process Computer Use service. Holds only a bounded, image-free session cache
/// and spawns zero background threads or child processes when idle.
#[derive(Debug, Default)]
pub struct DesktopPilotService {
    session: Arc<SessionStore>,
    kill_latched: Arc<AtomicBool>,
}

impl DesktopPilotService {
    pub fn new() -> Self {
        Self {
            session: Arc::new(SessionStore::new()),
            kill_latched: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_kill_latched(&self) -> bool {
        self.kill_latched.load(Ordering::Relaxed)
    }

    pub fn reset_kill_switch(&self) {
        self.kill_latched.store(false, Ordering::Relaxed);
    }

    pub fn tool_definitions(&self) -> Vec<DesktopToolDef> {
        tools::tool_definitions()
    }

    pub async fn call_tool(
        &self,
        tool_name: &str,
        arguments: Value,
        env_map: &BTreeMap<String, String>,
    ) -> DesktopToolResult {
        if self.kill_latched.load(Ordering::Relaxed)
            && !matches!(tool_name, "get_action_log" | "reset_kill_switch")
        {
            return DesktopToolResult::from_error(&model::DesktopError::perm_denied(
                "Desktop Pilot kill switch is latched after double-Esc. Call `reset_kill_switch` or clear cache to resume.",
            ));
        }
        let cfg = DesktopConfig::from_env_map(env_map);
        tools::execute_tool(tool_name, arguments, cfg, Arc::clone(&self.session)).await
    }

    pub fn clear_cache(&self) {
        self.session.clear();
        self.kill_latched.store(false, Ordering::Relaxed);
        backend::clear_overlays();
    }
}
