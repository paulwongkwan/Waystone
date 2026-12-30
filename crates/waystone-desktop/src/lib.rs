pub mod atspi_core;
pub mod backend;
pub mod image_enc;
pub mod jpeg_enc;
pub mod keys;
pub mod linux_support;
pub mod model;
pub mod ocr;
pub mod overlay_render;
pub mod safety;
pub mod session;
pub mod settle;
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
        self.kill_latched.load(Ordering::Acquire)
    }

    pub fn reset_kill_switch(&self) {
        self.kill_latched.store(false, Ordering::Release);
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
        if tool_name == "reset_kill_switch" {
            self.reset_kill_switch();
        }
        if self.kill_latched.load(Ordering::Acquire)
            && !matches!(tool_name, "get_action_log" | "reset_kill_switch")
        {
            return DesktopToolResult::from_error(&model::DesktopError::perm_denied(
                "Desktop Pilot kill switch is latched after double-Esc. Call `reset_kill_switch` or clear cache to resume.",
            ));
        }
        let mut cfg = DesktopConfig::from_env_map(env_map);
        cfg.kill_latched = Some(Arc::clone(&self.kill_latched));
        tools::execute_tool(
            tool_name,
            arguments,
            cfg,
            Arc::clone(&self.session),
            Arc::clone(&self.kill_latched),
        )
        .await
    }

    pub fn clear_cache(&self) {
        self.session.clear();
        self.kill_latched.store(false, Ordering::Release);
        settle::clear_cache();
        backend::clear_overlays();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn kill_switch_blocks_tools_and_reset_kill_switch_clears_latch() {
        let svc = DesktopPilotService::new();
        let env = BTreeMap::new();
        assert!(!svc.is_kill_latched());

        // Simulate double-Esc setting the kill latch.
        svc.kill_latched.store(true, Ordering::Release);
        assert!(svc.is_kill_latched());

        // Normal tools must be blocked with PERM_DENIED while latched.
        let blocked = svc.call_tool("list_apps", json!({}), &env).await;
        assert!(blocked.is_error);
        assert_eq!(
            blocked.structured_content.as_ref().and_then(|v| v["code"].as_str()),
            Some("PERM_DENIED")
        );

        // get_action_log remains accessible while latched.
        let log_res = svc.call_tool("get_action_log", json!({"limit": 5}), &env).await;
        assert!(!log_res.is_error);

        // Calling reset_kill_switch via call_tool must actually clear the latch!
        let reset_res = svc.call_tool("reset_kill_switch", json!({}), &env).await;
        assert!(!reset_res.is_error);
        assert!(!svc.is_kill_latched());

        // Subsequent tool calls work again.
        let clear_res = svc
            .call_tool("annotate_screen", json!({"action": "clear"}), &env)
            .await;
        assert!(!clear_res.is_error);
    }
}
