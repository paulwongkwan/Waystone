pub mod fetch;
pub mod filesystem;
pub mod time;
pub mod windiag;

use anyhow::Result;
use serde_json::Value;
use waystone_core::PluginUserConfig;

use crate::protocol::{McpCallToolResult, McpToolDef};

pub fn builtin_tools(plugin_id: &str) -> Vec<McpToolDef> {
    match plugin_id {
        "filesystem" => filesystem::tools(),
        "fetch" => fetch::tools(),
        "time" => time::tools(),
        "windows-diagnostics" => windiag::tools(),
        _ => Vec::new(),
    }
}

pub async fn call_builtin(
    plugin_id: &str,
    tool_name: &str,
    args: Value,
    cfg: &PluginUserConfig,
) -> Result<McpCallToolResult> {
    match plugin_id {
        "filesystem" => filesystem::call(tool_name, args, cfg),
        "fetch" => fetch::call(tool_name, args).await,
        "time" => time::call(tool_name, args),
        "windows-diagnostics" => windiag::call(tool_name, args),
        _ => Ok(McpCallToolResult::error(format!(
            "Unknown built-in plugin: {plugin_id}"
        ))),
    }
}
