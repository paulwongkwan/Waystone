pub mod atspi_core;
pub mod backend;
pub mod image_enc;
pub mod jpeg_enc;
pub mod keys;
pub mod model;
pub mod overlay_render;
pub mod safety;
pub mod session;
pub mod tools;

use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

pub use backend::DesktopConfig;
pub use model::{DesktopContent, DesktopToolDef, DesktopToolResult};
use session::SessionStore;

pub const PLUGIN_ID: &str = "desktop-pilot";

/// Native in-process Computer Use service. Holds only a bounded, image-free session cache
/// and spawns zero background threads or child processes when idle.
#[derive(Debug, Default)]
pub struct DesktopPilotService {
    session: Arc<SessionStore>,
}

impl DesktopPilotService {
    pub fn new() -> Self {
        Self {
            session: Arc::new(SessionStore::new()),
        }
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
        let cfg = DesktopConfig::from_env_map(env_map);
        tools::execute_tool(tool_name, arguments, cfg, Arc::clone(&self.session)).await
    }

    pub fn clear_cache(&self) {
        self.session.clear();
        backend::clear_overlays();
    }
}
