use anyhow::{Context, Result};
use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Mutex as AsyncMutex};
use url::Url;
use waystone_core::{
    is_zh_hk, rank_documents, AppConfig, AuthMode, Database, PluginManifest, PluginRuntime,
    PluginUserConfig, SearchCandidate, SecretVault, ToolRecord,
};
use waystone_skills::{SkillCatalog, SkillFilter, SkillListQuery, SkillResolution, SortBy};

use crate::catalog::{default_plugins, sync_bundled_plugin_skills};
use crate::code_mode::CodeExecLimits;
use crate::google_chat;
use crate::job::{runtime_available, WindowsJobObject};
use crate::oauth::OAuthManager;
use crate::protocol::{
    JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef,
};
use crate::scratchpad::ResultScratchpad;
use crate::transport::http::{HttpAuth, HttpMcpClient};
use crate::transport::stdio::StdioClient;
use crate::ts_schema::{render_tool_ts_signature, SchemaFormat};

struct RunningStdio {
    client: Arc<StdioClient>,
    last_used: Instant,
}

#[derive(Debug, Clone)]
struct RespawnBackoff {
    consecutive_failures: u32,
    next_retry_at: Instant,
}

fn keep_warm_backoff_secs(failures: u32) -> u64 {
    let shift = failures.saturating_sub(1).min(4);
    30u64.saturating_mul(1u64 << shift).min(300)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginAuthRequirement {
    Ready,
    NeedsGoogleOAuthCredentials,
    NeedsOAuthLogin,
    NeedsRequiredSecret,
}

/// Returns true when a tool name contains mutating/destructive action verbs.
pub fn is_write_or_destructive_tool(tool_name: &str) -> bool {
    const WRITE_VERBS: &[&str] = &[
        "write", "create", "delete", "remove", "drop", "update", "edit", "modify", "send",
        "post", "put", "patch", "append", "insert", "merge", "push", "deploy", "publish",
        "refund", "charge", "cancel", "revoke", "archive", "trash", "move", "rename",
        "clear", "reset", "destroy", "kill", "close", "draft", "compose", "reply",
        "forward", "share", "grant", "set", "add", "execute", "exec", "eval", "click",
        "type", "fill", "submit", "navigate", "upload", "press", "drag", "scroll", "perform",
        "focus", "hover", "batch",
    ];
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in tool_name.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(cur.to_ascii_lowercase());
                cur.clear();
            }
        } else {
            if ch.is_ascii_uppercase() && !cur.is_empty() {
                tokens.push(cur.to_ascii_lowercase());
                cur.clear();
            }
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur.to_ascii_lowercase());
    }
    tokens.iter().any(|t| WRITE_VERBS.contains(&t.as_str()))
}

/// Generates pretty-printed sample JSON arguments from an MCP tool `input_schema`.
pub fn sample_arguments_from_schema(schema: &Value) -> String {
    fn sample_value(prop: &Value) -> Value {
        if let Some(ex) = prop.get("default") {
            return ex.clone();
        }
        if let Some(first) = prop.get("enum").and_then(|e| e.as_array()).and_then(|a| a.first()) {
            return first.clone();
        }
        match prop.get("type").and_then(|t| t.as_str()).unwrap_or("string") {
            "integer" | "number" => json!(0),
            "boolean" => json!(false),
            "array" => json!([]),
            "object" => json!({}),
            _ => json!(""),
        }
    }

    let mut out = serde_json::Map::new();
    if let Some(props) = schema.get("properties").and_then(|v| v.as_object()) {
        for (k, v) in props {
            out.insert(k.clone(), sample_value(v));
        }
    }
    serde_json::to_string_pretty(&Value::Object(out)).unwrap_or_else(|_| "{}".into())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginRuntimeState {
    pub manifest: PluginManifest,
    pub enabled: bool,
    pub keep_warm: bool,
    pub running: bool,
    pub runtime_found: bool,
    pub requires_oauth: bool,
    pub oauth_signed_in: bool,
    pub active_oauth_account: Option<String>,
    pub secret_configured: bool,
    pub indexed_tools: usize,
    pub read_only_mode: bool,
    pub disabled_tools_count: usize,
    pub last_error: Option<String>,
}

/// Core Waystone MCP + Skill Gateway engine.
pub struct McpGateway {
    db: Database,
    config: RwLock<AppConfig>,
    vault: SecretVault,
    oauth: OAuthManager,
    skills: SkillCatalog,
    http_client: HttpMcpClient,
    desktop_pilot: Arc<waystone_desktop::DesktopPilotService>,
    job: Option<WindowsJobObject>,
    stdio_pool: AsyncMutex<HashMap<String, RunningStdio>>,
    stdio_spawn_locks: AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    respawn_backoff: RwLock<HashMap<String, RespawnBackoff>>,
    plugin_errors: RwLock<HashMap<String, String>>,
    plugin_logs: RwLock<HashMap<String, VecDeque<String>>>,
    on_plugins_changed: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
    plugins_changed_tx: broadcast::Sender<()>,
    scratchpad: ResultScratchpad,
    persist_config: bool,
}

impl McpGateway {
    pub fn new(db: Database, config: AppConfig, vault: SecretVault) -> Result<Arc<Self>> {
        let skills = SkillCatalog::new(db.clone());
        let oauth = OAuthManager::new(vault.clone());
        let job = WindowsJobObject::new().ok();
        let (plugins_changed_tx, _) = broadcast::channel(64);
        let persist_config = !db.is_in_memory() || std::env::var_os("WAYSTONE_DATA_DIR").is_some();

        let gw = Arc::new(Self {
            db,
            config: RwLock::new(config),
            vault,
            oauth,
            skills,
            http_client: HttpMcpClient::new(),
            desktop_pilot: Arc::new(waystone_desktop::DesktopPilotService::new()),
            job,
            stdio_pool: AsyncMutex::new(HashMap::new()),
            stdio_spawn_locks: AsyncMutex::new(HashMap::new()),
            respawn_backoff: RwLock::new(HashMap::new()),
            plugin_errors: RwLock::new(HashMap::new()),
            plugin_logs: RwLock::new(HashMap::new()),
            on_plugins_changed: RwLock::new(None),
            plugins_changed_tx,
            scratchpad: ResultScratchpad::new(),
            persist_config,
        });

        {
            let cfg = gw.read_config().clone();
            let manifests = gw.all_manifests_from_cfg(&cfg);
            let active_ids: Vec<String> = manifests.iter().map(|m| m.id.clone()).collect();
            let _ = gw.db.prune_removed_plugin_tools(&active_ids);
            let _ = sync_bundled_plugin_skills(&gw.db, &cfg, &manifests);
            let enabled_ids: Vec<String> = manifests
                .iter()
                .filter(|m| cfg.is_plugin_enabled(&m.id, m.default_enabled))
                .map(|m| m.id.clone())
                .collect();
            let _ = gw
                .db
                .apply_skill_overrides_for_enabled_plugins(&cfg.skill_overrides, &enabled_ids);
            for m in &manifests {
                if matches!(m.runtime, PluginRuntime::Builtin)
                    && cfg.is_plugin_enabled(&m.id, m.default_enabled)
                {
                    let defs = gw.builtin_tools_for(&m.id);
                    if !defs.is_empty() {
                        let now = Utc::now().to_rfc3339();
                        let records: Vec<ToolRecord> = defs
                            .into_iter()
                            .map(|t| ToolRecord {
                                plugin_id: m.id.clone(),
                                qualified_name: format!("{}__{}", m.id, t.name),
                                tool_name: t.name,
                                description: t.description.unwrap_or_default(),
                                input_schema: t.input_schema,
                                updated_at: now.clone(),
                            })
                            .collect();
                        let _ = gw.db.replace_plugin_tools(&m.id, &records);
                    }
                }
            }
        }

        Ok(gw)
    }

    pub fn scratchpad(&self) -> &ResultScratchpad {
        &self.scratchpad
    }

    fn read_config(&self) -> std::sync::RwLockReadGuard<'_, AppConfig> {
        self.config.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_config(&self) -> std::sync::RwLockWriteGuard<'_, AppConfig> {
        self.config.write().unwrap_or_else(|e| e.into_inner())
    }

    fn read_plugin_errors(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, String>> {
        self.plugin_errors.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_plugin_errors(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, String>> {
        self.plugin_errors.write().unwrap_or_else(|e| e.into_inner())
    }

    fn read_plugin_logs(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, VecDeque<String>>> {
        self.plugin_logs.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_plugin_logs(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, VecDeque<String>>> {
        self.plugin_logs.write().unwrap_or_else(|e| e.into_inner())
    }

    fn write_backoff(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, RespawnBackoff>> {
        self.respawn_backoff.write().unwrap_or_else(|e| e.into_inner())
    }

    fn clear_respawn_backoff(&self, plugin_id: &str) {
        self.write_backoff().remove(plugin_id);
    }

    async fn spawn_lock_for(&self, plugin_id: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self.stdio_spawn_locks.lock().await;
        Arc::clone(
            locks
                .entry(plugin_id.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn append_plugin_log(&self, plugin_id: &str, msg: impl AsRef<str>) {
        let stamped = format!("[{}] {}", Local::now().format("%H:%M:%S"), msg.as_ref());
        let mut guard = self.write_plugin_logs();
        let buf = guard
            .entry(plugin_id.to_string())
            .or_insert_with(|| VecDeque::with_capacity(150));
        if buf.len() >= 150 {
            buf.pop_front();
        }
        buf.push_back(stamped);
    }

    /// Returns a human-readable block reason if `tool_name` is disabled on `plugin_id`
    /// either explicitly or via Read-Only Safe Mode.
    pub fn is_tool_blocked(&self, plugin_id: &str, tool_name: &str) -> Option<String> {
        let cfg = self.config_snapshot();
        let ucfg = cfg.plugins.get(plugin_id)?;
        if ucfg.disabled_tools.iter().any(|t| t == tool_name) {
            return Some(format!(
                "Tool `{plugin_id}__{tool_name}` is disabled in Waystone tool settings."
            ));
        }
        if ucfg.read_only_mode && is_write_or_destructive_tool(tool_name) {
            return Some(format!(
                "Tool `{plugin_id}__{tool_name}` is blocked because `{plugin_id}` is in Read-Only Safe Mode."
            ));
        }
        None
    }

    pub fn set_plugin_read_only(&self, plugin_id: &str, read_only: bool) -> Result<()> {
        self.update_config(|cfg| {
            cfg.plugins.entry(plugin_id.to_string()).or_default().read_only_mode = read_only;
        })?;
        self.append_plugin_log(
            plugin_id,
            if read_only {
                "Safe Mode (read-only) enabled"
            } else {
                "Safe Mode (read-only) disabled"
            },
        );
        self.notify_plugins_changed();
        Ok(())
    }

    pub fn set_tool_enabled(&self, plugin_id: &str, tool_name: &str, enabled: bool) -> Result<()> {
        self.update_config(|cfg| {
            let ucfg = cfg.plugins.entry(plugin_id.to_string()).or_default();
            toggle_vec_item(&mut ucfg.disabled_tools, tool_name, !enabled);
        })?;
        self.append_plugin_log(
            plugin_id,
            format!(
                "Tool `{tool_name}` {}",
                if enabled { "enabled" } else { "disabled" }
            ),
        );
        self.notify_plugins_changed();
        Ok(())
    }

    pub async fn get_plugin_logs(&self, plugin_id: &str) -> Vec<String> {
        let mut lines: Vec<String> = self
            .read_plugin_logs()
            .get(plugin_id)
            .map(|d| d.iter().cloned().collect())
            .unwrap_or_default();
        let client_opt = {
            let pool = self.stdio_pool.lock().await;
            pool.get(plugin_id).map(|r| Arc::clone(&r.client))
        };
        if let Some(client) = client_opt {
            let stderr_lines = client.stderr_lines().await;
            for line in stderr_lines {
                lines.push(format!("[stderr] {line}"));
            }
        }
        lines
    }

    pub fn clear_plugin_logs(&self, plugin_id: &str) {
        self.write_plugin_logs().remove(plugin_id);
    }

    pub async fn restart_plugin(&self, plugin_id: &str) -> Result<usize> {
        self.stop_stdio_plugin(plugin_id).await;
        if plugin_id == waystone_desktop::PLUGIN_ID {
            self.desktop_pilot.clear_cache();
        }
        self.write_plugin_errors().remove(plugin_id);
        self.clear_respawn_backoff(plugin_id);
        self.append_plugin_log(plugin_id, "Restart requested; re-indexing tools");
        let res = self.refresh_plugin_tools(plugin_id).await;
        self.notify_plugins_changed();
        res
    }

    pub fn list_plugin_oauth_accounts(&self, plugin_id: &str) -> Vec<String> {
        self.vault.list_oauth_accounts(plugin_id)
    }

    pub fn active_plugin_oauth_account(&self, plugin_id: &str) -> Option<String> {
        let accounts = self.vault.list_oauth_accounts(plugin_id);
        let configured = self
            .config_snapshot()
            .plugins
            .get(plugin_id)
            .and_then(|c| c.active_oauth_account.clone())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        if let Some(c) = configured {
            if accounts.iter().any(|a| a == &c) {
                return Some(c);
            }
        }
        accounts.into_iter().next()
    }

    pub async fn set_active_plugin_oauth_account(
        &self,
        plugin_id: &str,
        account: &str,
    ) -> Result<()> {
        let acct = account.trim().to_ascii_lowercase();
        let available = self.vault.list_oauth_accounts(plugin_id);
        if !available.iter().any(|a| a == &acct) {
            anyhow::bail!("OAuth account `{acct}` is not connected for `{plugin_id}`");
        }
        self.update_config(|cfg| {
            cfg.plugins
                .entry(plugin_id.to_string())
                .or_default()
                .active_oauth_account = Some(acct.clone());
        })?;
        self.append_plugin_log(plugin_id, format!("Switched active OAuth account to `{acct}`"));
        if let Err(err) = self.refresh_plugin_tools(plugin_id).await {
            self.write_plugin_errors()
                .insert(plugin_id.to_string(), err.to_string());
        } else {
            self.write_plugin_errors().remove(plugin_id);
        }
        self.notify_plugins_changed();
        Ok(())
    }

    pub async fn remove_plugin_oauth_account(&self, plugin_id: &str, account: &str) -> Result<bool> {
        let acct = account.trim().to_ascii_lowercase();
        let removed = self.vault.remove_oauth_token_for(plugin_id, Some(&acct))?;
        if removed {
            let remaining = self.vault.list_oauth_accounts(plugin_id);
            let _ = self.update_config(|cfg| {
                let entry = cfg.plugins.entry(plugin_id.to_string()).or_default();
                if entry.active_oauth_account.as_deref() == Some(acct.as_str()) {
                    entry.active_oauth_account = remaining.first().cloned();
                }
            });
            self.append_plugin_log(plugin_id, format!("Removed OAuth account `{acct}`"));
            self.notify_plugins_changed();
        }
        Ok(removed)
    }

    pub fn set_on_plugins_changed<F>(&self, cb: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        *self
            .on_plugins_changed
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(cb));
    }

    pub fn subscribe_plugins_changed(&self) -> broadcast::Receiver<()> {
        self.plugins_changed_tx.subscribe()
    }

    /// Wakes UI subscribers (lists refresh) without re-syncing agent files or projections.
    pub fn notify_ui_refresh(&self) {
        let _ = self.plugins_changed_tx.send(());
    }

    pub fn notify_plugins_changed(&self) {
        let _ = self.plugins_changed_tx.send(());
        let cb = self
            .on_plugins_changed
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(f) = cb {
            f();
        }
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn skills(&self) -> &SkillCatalog {
        &self.skills
    }

    pub fn oauth(&self) -> &OAuthManager {
        &self.oauth
    }

    pub fn vault(&self) -> &SecretVault {
        &self.vault
    }

    pub fn github_token(&self) -> Option<String> {
        self.vault.get("secret:github:GITHUB_PAT")
    }

    /// False for gateways on a throw-away in-memory DB (tests): they never touch the real config file.
    pub fn persists_config(&self) -> bool {
        self.persist_config
    }

    pub fn config_snapshot(&self) -> AppConfig {
        self.read_config().clone()
    }

    pub fn update_config<F>(&self, f: F) -> Result<AppConfig>
    where
        F: FnOnce(&mut AppConfig),
    {
        // Transactional: mutate a copy, persist it, and only then publish it in memory,
        // so a failed save never leaves the UI showing state that is not on disk.
        let mut guard = self.write_config();
        let mut next = guard.clone();
        f(&mut next);
        if self.persist_config {
            next.save()?;
        }
        *guard = next.clone();
        Ok(next)
    }

    pub fn all_manifests(&self) -> Vec<PluginManifest> {
        let cfg = self.read_config();
        self.all_manifests_from_cfg(&cfg)
    }

    fn all_manifests_from_cfg(&self, cfg: &AppConfig) -> Vec<PluginManifest> {
        let mut list = default_plugins();
        for mut custom in cfg.custom_plugins.clone() {
            if list.iter().any(|m| m.id == custom.id) {
                continue;
            }
            custom.custom = true;
            list.push(custom);
        }
        list.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.to_lowercase().cmp(&b.id.to_lowercase()))
        });
        list
    }

    pub fn enabled_manifests(&self) -> Vec<PluginManifest> {
        let cfg = self.read_config();
        self.all_manifests_from_cfg(&cfg)
            .into_iter()
            .filter(|m| cfg.is_plugin_enabled(&m.id, m.default_enabled))
            .collect()
    }

    pub fn enabled_plugin_ids(&self) -> Vec<String> {
        self.enabled_manifests()
            .into_iter()
            .map(|m| m.id)
            .collect()
    }

    /// Concise dynamic instructions returned during MCP `initialize` without duplicating the
    /// full server catalog already advertised on `search_tools`.
    pub fn build_mcp_instructions(&self) -> String {
        if self.enabled_manifests().is_empty() {
            "Waystone MCP Gateway: use `search_tools` to find tools, skills, and `waystone__*` plugin tools; use `call_tool` for single calls, `skill:<name>`, or JS `code` mode.".into()
        } else {
            "Waystone MCP Gateway: use `search_tools` to discover enabled tools (TS signatures), skills, and `waystone__*` tools; use `call_tool` for single calls, `skill:<name>`, or JS `code` mode (prefer `code` mode for `list_*`/`search_*`/multi-step filtering and `saveVar`/`getVar`).".into()
        }
    }

    pub fn find_manifest_by_name_or_id(&self, query: &str) -> Option<PluginManifest> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        let all = self.all_manifests();
        if let Some(m) = all.iter().find(|m| m.id == q) {
            return Some(m.clone());
        }
        if let Some(m) = all.iter().find(|m| m.id.eq_ignore_ascii_case(q)) {
            return Some(m.clone());
        }
        if let Some(m) = all.iter().find(|m| m.name.eq_ignore_ascii_case(q)) {
            return Some(m.clone());
        }
        let slug = slugify_plugin_id(q);
        if !slug.is_empty() {
            if let Some(m) = all.iter().find(|m| m.id.eq_ignore_ascii_case(&slug)) {
                return Some(m.clone());
            }
        }
        None
    }

    /// Registers a new custom MCP plugin, rejecting any duplicate `id` or `name` across
    /// both default catalog plugins and existing custom plugins.
    pub async fn add_custom_plugin(
        &self,
        manifest: PluginManifest,
        attach: bool,
        secrets: Vec<(String, String)>,
    ) -> Result<Value> {
        let id = manifest.id.trim().to_string();
        let name = manifest.name.trim().to_string();
        if id.is_empty() || name.is_empty() {
            anyhow::bail!("Custom MCP plugin `id` and `name` cannot be empty");
        }

        match &manifest.runtime {
            PluginRuntime::Stdio { command, .. } if command.trim().is_empty() => {
                anyhow::bail!("Custom Stdio MCP server requires a non-empty `command`");
            }
            PluginRuntime::RemoteHttp { url, .. } => {
                let u = url.trim();
                if !(u.starts_with("http://") || u.starts_with("https://")) {
                    anyhow::bail!("Custom Remote HTTP MCP server URL must start with http:// or https://");
                }
            }
            _ => {}
        }

        if let Some(existing) = self.all_manifests().into_iter().find(|m| {
            m.id.eq_ignore_ascii_case(&id)
                || m.name.eq_ignore_ascii_case(&name)
                || m.id.eq_ignore_ascii_case(&name)
                || m.name.eq_ignore_ascii_case(&id)
        }) {
            anyhow::bail!(
                "Plugin `{}` (id: `{}`) already exists in Waystone; refusing to add duplicate custom MCP. To attach the existing plugin, call `add_tool` with only `name`, or remove a custom plugin first with `remove_tool` (`delete_custom: true`).",
                existing.name,
                existing.id
            );
        }

        for (vault_key, val) in secrets {
            if !val.trim().is_empty() {
                self.vault.set(vault_key, val.trim())?;
            }
        }

        let mut normalized = manifest;
        normalized.id = id.clone();
        normalized.name = name.clone();
        normalized.custom = true;

        self.update_config(|cfg| {
            cfg.custom_plugins.push(normalized);
            cfg.plugins.entry(id.clone()).or_default().enabled = attach;
        })?;

        let mut warning: Option<String> = None;
        let mut indexed_tools = 0usize;
        if attach {
            match self.refresh_plugin_tools(&id).await {
                Ok(cnt) => {
                    indexed_tools = cnt;
                    self.write_plugin_errors().remove(&id);
                }
                Err(err) => {
                    let msg = err.to_string();
                    self.write_plugin_errors().insert(id.clone(), msg.clone());
                    warning = Some(msg);
                }
            }
        }

        self.notify_plugins_changed();
        Ok(json!({
            "action": if attach { "added_and_attached" } else { "added" },
            "plugin_id": id,
            "name": name,
            "custom": true,
            "enabled": attach,
            "indexed_tools": indexed_tools,
            "warning": warning
        }))
    }

    /// Dynamically attaches an existing catalog or custom plugin to the active gateway session.
    pub async fn attach_existing_plugin(&self, name_or_id: &str) -> Result<Value> {
        let Some(manifest) = self.find_manifest_by_name_or_id(name_or_id) else {
            let available: Vec<String> = self.all_manifests().into_iter().map(|m| m.id).collect();
            anyhow::bail!(
                "Plugin `{}` not found in Waystone. Available plugins: {}. To add a new custom MCP server, pass `command` (Stdio) or `url` (Streamable HTTP) to `add_tool`.",
                name_or_id.trim(),
                available.join(", ")
            );
        };

        self.set_plugin_enabled(&manifest.id, true).await?;
        let indexed_tools = self
            .db
            .count_tools_for_plugins(std::slice::from_ref(&manifest.id))
            .unwrap_or(0);
        let warning = self.read_plugin_errors().get(&manifest.id).cloned();
        self.notify_plugins_changed();

        Ok(json!({
            "action": "attached",
            "plugin_id": manifest.id,
            "name": manifest.name,
            "custom": manifest.custom,
            "enabled": true,
            "indexed_tools": indexed_tools,
            "warning": warning,
            "setup_instructions": manifest.setup_instructions,
            "setup_url": manifest.setup_url
        }))
    }

    /// Detaches a plugin from the active session, and optionally deletes it if it is custom.
    pub async fn detach_or_remove_plugin(
        &self,
        name_or_id: &str,
        delete_custom: bool,
    ) -> Result<Value> {
        let Some(manifest) = self.find_manifest_by_name_or_id(name_or_id) else {
            anyhow::bail!("Plugin `{}` not found in Waystone", name_or_id.trim());
        };

        self.set_plugin_enabled(&manifest.id, false).await?;

        let (action, note) = if delete_custom && manifest.custom {
            self.update_config(|cfg| {
                cfg.custom_plugins.retain(|m| m.id != manifest.id);
                cfg.plugins.remove(&manifest.id);
            })?;
            let _ = self.db.replace_plugin_tools(&manifest.id, &[]);
            self.write_plugin_errors().remove(&manifest.id);
            let _ = self.vault.remove_oauth_token(&manifest.id);
            let _ = self.vault.remove(&format!("pat:{}", manifest.id));
            match &manifest.runtime {
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::BearerSecret { secret_key, .. }
                        | AuthMode::HeaderSecret { secret_key, .. },
                    ..
                } => {
                    let _ = self.vault.remove(&format!("secret:{}:{secret_key}", manifest.id));
                }
                PluginRuntime::Stdio { env_keys, .. } => {
                    for k in env_keys {
                        let _ = self.vault.remove(&format!("secret:{}:{k}", manifest.id));
                    }
                }
                _ => {}
            }
            ("deleted_custom", None)
        } else if delete_custom && !manifest.custom {
            (
                "detached",
                Some("Built-in catalog plugins are detached (disabled) rather than permanently deleted."),
            )
        } else {
            ("detached", None)
        };

        self.notify_plugins_changed();
        Ok(json!({
            "action": action,
            "plugin_id": manifest.id,
            "name": manifest.name,
            "custom": manifest.custom,
            "enabled": false,
            "note": note
        }))
    }

    /// Parses and imports one or more custom MCP servers from pasted JSON (supports
    /// `{"mcpServers": {...}}`, `{"servers": {...}}`, `{"context_servers": {...}}`,
    /// named maps, or single server objects with `command` or `url`/`serverUrl`/`httpUrl`).
    pub async fn add_custom_plugins_from_json(
        &self,
        raw_json: &str,
        fallback_id: Option<&str>,
        fallback_name: Option<&str>,
        attach: bool,
    ) -> Result<Value> {
        let entries = parse_custom_mcp_json(raw_json, fallback_id, fallback_name)?;
        let mut added = Vec::new();
        let mut errors = Vec::new();

        for (manifest, secrets) in entries {
            let pid = manifest.id.clone();
            match self.add_custom_plugin(manifest, attach, secrets).await {
                Ok(val) => added.push(val),
                Err(err) => errors.push(format!("{pid}: {err}")),
            }
        }

        if added.is_empty() {
            anyhow::bail!("{}", errors.join("; "));
        }

        Ok(json!({
            "added": added,
            "skipped_errors": errors
        }))
    }

    async fn handle_add_tool(&self, args: Value) -> Result<Value> {
        let explicit_id = args
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let fallback_name = args
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let attach = args.get("attach").and_then(|v| v.as_bool()).unwrap_or(true);

        if let Some(raw_val) = args.get("json") {
            let raw_str = match raw_val {
                Value::String(s) => s.trim().to_string(),
                other if !other.is_null() => serde_json::to_string(other)?,
                _ => String::new(),
            };
            if !raw_str.is_empty() {
                return self
                    .add_custom_plugins_from_json(&raw_str, explicit_id, fallback_name, attach)
                    .await;
            }
        }

        let name = fallback_name.or(explicit_id).unwrap_or("");
        if name.is_empty() {
            anyhow::bail!("`name` (or `json`) is required for `add_tool`");
        }

        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let url = args
            .get("url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if command.is_some() && url.is_some() {
            anyhow::bail!("Specify either `command` (Stdio) or `url` (Remote Streamable HTTP), not both");
        }

        // Attach mode: no command and no url -> attach existing plugin by name or ID.
        if command.is_none() && url.is_none() {
            return self.attach_existing_plugin(explicit_id.unwrap_or(name)).await;
        }

        // Custom server registration mode.
        reject_path_like_plugin_name(name)?;
        if let Some(eid) = explicit_id {
            reject_path_like_plugin_name(eid)?;
        }
        let id = explicit_id
            .map(slugify_plugin_id)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slugify_plugin_id(name));
        if id.is_empty() {
            anyhow::bail!("Could not derive a valid plugin ID from `{name}`");
        }

        let description = args
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Custom MCP server added via add_tool")
            .to_string();
        let category = args
            .get("category")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Custom")
            .to_string();
        let setup_instructions = args
            .get("setup_instructions")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let setup_url = args
            .get("setup_url")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let mut secrets: Vec<(String, String)> = Vec::new();
        let mut secret_required = false;

        let runtime = if let Some(cmd) = command {
            let cmd_args: Vec<String> = args
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let mut env_keys: Vec<String> = args
                .get("env_keys")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();

            if let Some(env_map) = args.get("env").and_then(|v| v.as_object()) {
                for (k, v) in env_map {
                    let k_trim = k.trim();
                    if k_trim.is_empty() {
                        continue;
                    }
                    if !env_keys.iter().any(|existing| existing == k_trim) {
                        env_keys.push(k_trim.to_string());
                    }
                    if let Some(val_str) = v.as_str() {
                        secrets.push((format!("secret:{id}:{k_trim}"), val_str.to_string()));
                    }
                }
            }

            PluginRuntime::Stdio {
                command: cmd.to_string(),
                args: cmd_args,
                env_keys,
            }
        } else {
            let endpoint = url.unwrap().to_string();
            let auth_mode_str = args
                .get("auth_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
                .trim()
                .to_ascii_lowercase();
            let auth_mode = match auth_mode_str.as_str() {
                "oauth" | "oauth2" => AuthMode::OAuth2 {
                    scopes: vec![],
                    client_id: None,
                    authorization_endpoint: None,
                    token_endpoint: None,
                },
                "bearer" => {
                    let sk = args
                        .get("bearer_secret_key")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("API_TOKEN")
                        .to_string();
                    secret_required = true;
                    if let Some(tok) = args.get("bearer_token").and_then(|v| v.as_str()) {
                        if !tok.trim().is_empty() {
                            secrets.push((format!("secret:{id}:{sk}"), tok.trim().to_string()));
                        }
                    }
                    AuthMode::BearerSecret {
                        secret_key: sk.clone(),
                        hint: format!("{sk} Bearer Token"),
                    }
                }
                _ => AuthMode::None,
            };
            PluginRuntime::RemoteHttp {
                url: endpoint,
                auth_mode,
            }
        };

        let source_url = args
            .get("source_url")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| match &runtime {
                PluginRuntime::RemoteHttp { url, .. } => Some(url.clone()),
                _ => None,
            });
        let manifest = PluginManifest {
            id,
            name: name.to_string(),
            description,
            category,
            runtime,
            default_enabled: attach,
            custom: true,
            bundled_skill_names: vec![],
            setup_instructions,
            setup_url,
            source_url,
            secret_required,
        };

        self.add_custom_plugin(manifest, attach, secrets).await
    }

    async fn handle_remove_tool(&self, args: Value) -> Result<Value> {
        let name = args
            .get("name")
            .or_else(|| args.get("id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() {
            anyhow::bail!("`name` is required for `remove_tool`");
        }
        let delete_custom = args
            .get("delete_custom")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        self.detach_or_remove_plugin(name, delete_custom).await
    }

    pub async fn plugin_states(&self) -> Vec<PluginRuntimeState> {
        let cfg = self.config_snapshot();
        let manifests = self.all_manifests_from_cfg(&cfg);
        let running_ids: Vec<String> = {
            let pool = self.stdio_pool.lock().await;
            pool.keys().cloned().collect()
        };
        let errors = self.read_plugin_errors().clone();

        let mut out = Vec::with_capacity(manifests.len());
        for m in manifests {
            let enabled = cfg.is_plugin_enabled(&m.id, m.default_enabled);
            let keep_warm = cfg.plugins.get(&m.id).map(|c| c.keep_warm).unwrap_or(false);
            let running = match &m.runtime {
                PluginRuntime::Builtin => enabled,
                PluginRuntime::Stdio { .. } => running_ids.contains(&m.id),
                PluginRuntime::RemoteHttp { .. } => enabled,
            };
            let runtime_found = match &m.runtime {
                PluginRuntime::Builtin | PluginRuntime::RemoteHttp { .. } => true,
                PluginRuntime::Stdio { command, .. } => runtime_available(command),
            };
            let requires_oauth = matches!(
                &m.runtime,
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::OAuth2 { .. },
                    ..
                }
            );
            let active_oauth_account = if requires_oauth {
                self.active_plugin_oauth_account(&m.id)
            } else {
                None
            };
            let oauth_signed_in = if requires_oauth {
                active_oauth_account.is_some()
            } else {
                false
            };
            let secret_configured = match &m.runtime {
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::BearerSecret { secret_key, .. }
                        | AuthMode::HeaderSecret { secret_key, .. },
                    ..
                } => self
                    .vault
                    .get(&format!("secret:{}:{secret_key}", m.id))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false),
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::OAuth2 { .. },
                    ..
                } => self
                    .vault
                    .get(&format!("pat:{}", m.id))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false),
                PluginRuntime::Stdio { env_keys, .. } => env_keys
                    .iter()
                    .any(|k| {
                        self.vault
                            .get(&format!("secret:{}:{k}", m.id))
                            .map(|v| !v.trim().is_empty())
                            .unwrap_or(false)
                    }),
                _ => false,
            };
            let indexed_tools = self
                .db
                .count_tools_for_plugins(std::slice::from_ref(&m.id))
                .unwrap_or(0);
            let read_only_mode = cfg
                .plugins
                .get(&m.id)
                .map(|c| c.read_only_mode)
                .unwrap_or(false);
            let disabled_tools_count = cfg
                .plugins
                .get(&m.id)
                .map(|c| c.disabled_tools.len())
                .unwrap_or(0);

            out.push(PluginRuntimeState {
                last_error: errors.get(&m.id).cloned(),
                manifest: m,
                enabled,
                keep_warm,
                running,
                runtime_found,
                requires_oauth,
                oauth_signed_in,
                active_oauth_account,
                secret_configured,
                indexed_tools,
                read_only_mode,
                disabled_tools_count,
            });
        }
        out
    }

    pub async fn set_plugin_enabled(&self, plugin_id: &str, enabled: bool) -> Result<()> {
        self.update_config(|cfg| {
            let entry = cfg.plugins.entry(plugin_id.to_string()).or_default();
            entry.enabled = enabled;
        })?;
        // Skills are never enabled implicitly: disabling a plugin switches its skills off
        // (explicit `true` choices stay recorded); enabling it only restores those explicit choices.
        self.db.set_plugin_skills_availability(plugin_id, false)?;
        if enabled {
            self.clear_respawn_backoff(plugin_id);
            let overrides = self.read_config().skill_overrides.clone();
            for q in self.db.list_plugin_skill_qnames(plugin_id).unwrap_or_default() {
                if overrides.get(&q) == Some(&true) {
                    let _ = self.db.set_skill_available(&q, true);
                }
            }
        }
        self.db.bump_catalog_revision(None)?;

        if !enabled {
            self.clear_respawn_backoff(plugin_id);
            self.stop_stdio_plugin(plugin_id).await;
            if plugin_id == waystone_desktop::PLUGIN_ID {
                self.desktop_pilot.clear_cache();
            }
        } else {
            // Best-effort tool cache warm on enable; if missing runtime or OAuth, record error without failing toggle.
            if let Err(err) = self.refresh_plugin_tools(plugin_id).await {
                tracing::warn!("Tool refresh on enable `{plugin_id}`: {err}");
                self.write_plugin_errors()
                    .insert(plugin_id.to_string(), err.to_string());
            } else {
                self.write_plugin_errors().remove(plugin_id);
            }
        }
        Ok(())
    }

    pub async fn stop_stdio_plugin(&self, plugin_id: &str) {
        let removed = {
            let mut pool = self.stdio_pool.lock().await;
            pool.remove(plugin_id)
        };
        if let Some(entry) = removed {
            entry.client.shutdown().await;
        }
    }

    pub async fn shutdown_all(&self) {
        let entries: Vec<RunningStdio> = {
            let mut pool = self.stdio_pool.lock().await;
            pool.drain().map(|(_, v)| v).collect()
        };
        for entry in entries {
            entry.client.shutdown().await;
        }
    }

    /// Background reaper task that stops idle stdio child processes to keep RAM tiny.
    pub fn spawn_idle_reaper(self: &Arc<Self>) {
        let gw = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            loop {
                interval.tick().await;
                let cfg = gw.config_snapshot();
                let ttl = Duration::from_secs(cfg.idle_timeout_secs.max(30));
                let mut to_stop = Vec::new();
                let mut to_respawn = Vec::new();
                {
                    let mut pool = gw.stdio_pool.lock().await;
                    let ids: Vec<String> = pool.keys().cloned().collect();
                    for id in ids {
                        let keep_warm = cfg.plugins.get(&id).map(|c| c.keep_warm).unwrap_or(false);
                        let enabled = cfg.plugins.get(&id).map(|c| c.enabled).unwrap_or(false);
                        if let Some(entry) = pool.get(&id) {
                            let alive = entry.client.is_alive().await;
                            let expired = !keep_warm && entry.last_used.elapsed() >= ttl;
                            if !alive || expired {
                                if let Some(removed) = pool.remove(&id) {
                                    if !alive && keep_warm && enabled {
                                        to_respawn.push(id.clone());
                                    }
                                    to_stop.push((id, removed));
                                }
                            }
                        }
                    }
                }
                for (id, entry) in to_stop {
                    tracing::info!("Stopping stdio MCP plugin `{id}` (idle or exited)");
                    entry.client.shutdown().await;
                }
                for id in to_respawn {
                    let now = Instant::now();
                    let due = {
                        let backoff = gw.respawn_backoff.read().unwrap_or_else(|e| e.into_inner());
                        backoff
                            .get(&id)
                            .map(|b| now >= b.next_retry_at)
                            .unwrap_or(true)
                    };
                    if !due {
                        continue;
                    }
                    tracing::info!("Respawning keep-warm stdio MCP plugin `{id}`");
                    match gw.refresh_plugin_tools(&id).await {
                        Ok(_) => {
                            gw.clear_respawn_backoff(&id);
                        }
                        Err(err) => {
                            let mut backoff = gw.write_backoff();
                            let entry = backoff.entry(id.clone()).or_insert(RespawnBackoff {
                                consecutive_failures: 0,
                                next_retry_at: now,
                            });
                            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                            let delay = keep_warm_backoff_secs(entry.consecutive_failures);
                            entry.next_retry_at = now + Duration::from_secs(delay);
                            tracing::warn!(
                                "Keep-warm respawn of `{id}` failed (attempt {}): {err}; next retry in {delay}s",
                                entry.consecutive_failures
                            );
                        }
                    }
                }
            }
        });
    }

    /// Starts every enabled stdio server flagged `keep_warm` (used at startup and by the UI).
    pub async fn warm_keep_warm_plugins(&self) {
        let cfg = self.config_snapshot();
        let ids: Vec<String> = self
            .all_manifests()
            .into_iter()
            .filter(|m| matches!(m.runtime, PluginRuntime::Stdio { .. }))
            .filter(|m| {
                cfg.plugins
                    .get(&m.id)
                    .map(|c| c.enabled && c.keep_warm)
                    .unwrap_or(false)
            })
            .map(|m| m.id)
            .collect();
        for id in ids {
            if let Err(err) = self.refresh_plugin_tools(&id).await {
                tracing::warn!("Keep-warm start of `{id}` failed: {err}");
                self.write_plugin_errors().insert(id, err.to_string());
            }
        }
    }

    pub async fn running_stdio_count(&self) -> usize {
        self.stdio_pool.lock().await.len()
    }

    /// Refreshes cached tool definitions in SQLite for a single plugin.
    pub async fn refresh_plugin_tools(&self, plugin_id: &str) -> Result<usize> {
        let manifest = self
            .all_manifests()
            .into_iter()
            .find(|m| m.id == plugin_id)
            .with_context(|| format!("Unknown plugin `{plugin_id}`"))?;
        let user_cfg = self
            .config_snapshot()
            .plugins
            .get(plugin_id)
            .cloned()
            .unwrap_or_default();

        let mut raw_tools: Vec<McpToolDef> = match &manifest.runtime {
            PluginRuntime::Builtin => self.builtin_tools_for(&manifest.id),
            PluginRuntime::Stdio { .. } => {
                let client = self.get_or_spawn_stdio(&manifest, &user_cfg).await?;
                client.list_tools().await?
            }
            PluginRuntime::RemoteHttp { url, auth_mode } => {
                let auth = self.resolve_http_auth(&manifest.id, auth_mode).await?;
                match self
                    .http_client
                    .list_tools_with_lang(url, auth.as_ref(), Some(self.accept_language()))
                    .await
                {
                    Ok(tools) => tools,
                    Err(err)
                        if matches!(auth_mode, AuthMode::OAuth2 { .. })
                            && err.to_string().contains("401 Unauthorized") =>
                    {
                        let failed_tok = match auth.as_ref() {
                            Some(HttpAuth::Bearer(t)) => Some(t.as_str()),
                            _ => None,
                        };
                        let acct = self.active_plugin_oauth_account(&manifest.id);
                        if let Ok(Some(new_tok)) = self
                            .oauth
                            .force_refresh_access_token_for(
                                &manifest.id,
                                acct.as_deref(),
                                failed_tok,
                            )
                            .await
                        {
                            self.http_client.invalidate_session(url, auth.as_ref()).await;
                            let fresh_auth = HttpAuth::Bearer(new_tok);
                            self.http_client
                                .list_tools_with_lang(
                                    url,
                                    Some(&fresh_auth),
                                    Some(self.accept_language()),
                                )
                                .await?
                        } else {
                            return Err(err);
                        }
                    }
                    Err(err) => return Err(err),
                }
            }
        };

        if manifest.id == google_chat::PLUGIN_ID {
            raw_tools = google_chat::merge_remote_tools(raw_tools);
        }

        let now = Utc::now().to_rfc3339();
        let records: Vec<ToolRecord> = raw_tools
            .into_iter()
            .map(|t| ToolRecord {
                plugin_id: manifest.id.clone(),
                qualified_name: format!("{}__{}", manifest.id, t.name),
                tool_name: t.name,
                description: t.description.unwrap_or_default(),
                input_schema: t.input_schema,
                updated_at: now.clone(),
            })
            .collect();

        let count = records.len();
        self.db.replace_plugin_tools(&manifest.id, &records)?;
        self.write_plugin_errors().remove(plugin_id);
        self.clear_respawn_backoff(plugin_id);
        self.append_plugin_log(plugin_id, format!("Indexed {count} tool(s)"));
        Ok(count)
    }

    async fn resolve_http_auth(
        &self,
        plugin_id: &str,
        auth_mode: &AuthMode,
    ) -> Result<Option<HttpAuth>> {
        match auth_mode {
            AuthMode::None => Ok(None),
            AuthMode::OAuth2 { .. } => {
                let acct = self.active_plugin_oauth_account(plugin_id);
                let tok = self
                    .oauth
                    .get_valid_access_token_for(plugin_id, acct.as_deref())
                    .await?;
                if let Some(t) = tok {
                    return Ok(Some(HttpAuth::Bearer(t)));
                }
                // Also allow optional personal access token stored under `pat:<plugin>`
                if let Some(pat) = self.vault.get(&format!("pat:{plugin_id}")) {
                    return Ok(Some(HttpAuth::Bearer(pat)));
                }
                Ok(None)
            }
            AuthMode::BearerSecret { secret_key, .. } => Ok(self
                .vault
                .get(&format!("secret:{plugin_id}:{secret_key}"))
                .map(HttpAuth::Bearer)),
            AuthMode::HeaderSecret {
                header_name,
                secret_key,
                ..
            } => Ok(self
                .vault
                .get(&format!("secret:{plugin_id}:{secret_key}"))
                .map(|val| HttpAuth::Header {
                    name: header_name.clone(),
                    value: val,
                })),
        }
    }

    async fn get_or_spawn_stdio(
        &self,
        manifest: &PluginManifest,
        user_cfg: &PluginUserConfig,
    ) -> Result<Arc<StdioClient>> {
        let spawn_lock = self.spawn_lock_for(&manifest.id).await;
        let _spawn_guard = spawn_lock.lock().await;

        let stale = {
            let mut pool = self.stdio_pool.lock().await;
            if let Some(existing) = pool.get_mut(&manifest.id) {
                if existing.client.is_alive().await {
                    existing.last_used = Instant::now();
                    return Ok(Arc::clone(&existing.client));
                }
            }
            pool.remove(&manifest.id)
        };
        if let Some(old) = stale {
            old.client.shutdown().await;
        }

        let PluginRuntime::Stdio {
            command,
            args,
            env_keys,
        } = &manifest.runtime
        else {
            anyhow::bail!("Plugin `{}` is not a stdio runtime", manifest.id);
        };

        let mut merged_args = args.clone();
        merged_args.extend(user_cfg.args.clone());

        let mut env_map = BTreeMap::new();
        for (k, v) in &user_cfg.env {
            env_map.insert(k.clone(), v.clone());
        }
        for key in env_keys {
            if let Some(val) = self.vault.get(&format!("secret:{}:{key}", manifest.id)) {
                env_map.insert(key.clone(), val);
            }
        }

        self.append_plugin_log(
            &manifest.id,
            format!("Spawning stdio process `{command}` ({})", merged_args.join(" ")),
        );
        let client = match StdioClient::spawn_and_initialize(
            command,
            &merged_args,
            &env_map,
            self.job.as_ref(),
        )
        .await
        {
            Ok(c) => Arc::new(c),
            Err(err) => {
                self.append_plugin_log(&manifest.id, format!("Startup failed: {err}"));
                return Err(err);
            }
        };

        let replaced = {
            let mut pool = self.stdio_pool.lock().await;
            pool.insert(
                manifest.id.clone(),
                RunningStdio {
                    client: Arc::clone(&client),
                    last_used: Instant::now(),
                },
            )
        };
        if let Some(old) = replaced {
            old.client.shutdown().await;
        }
        Ok(client)
    }

    /// Starts Chrome OAuth 2.1 login for an OAuth-enabled remote plugin (default account).
    pub async fn start_plugin_oauth(&self, plugin_id: &str) -> Result<String> {
        self.start_plugin_oauth_for_account(plugin_id, None).await
    }

    /// Starts Chrome OAuth 2.1 login for an OAuth-enabled remote plugin under an optional named account.
    pub async fn start_plugin_oauth_for_account(
        &self,
        plugin_id: &str,
        account: Option<&str>,
    ) -> Result<String> {
        let manifest = self
            .all_manifests()
            .into_iter()
            .find(|m| m.id == plugin_id)
            .with_context(|| format!("Unknown plugin `{plugin_id}`"))?;
        let cfg = self.config_snapshot();
        let user_cfg = cfg.plugins.get(plugin_id).cloned().unwrap_or_default();

        let PluginRuntime::RemoteHttp { url, auth_mode } = &manifest.runtime else {
            anyhow::bail!("Plugin `{plugin_id}` does not use remote HTTP/OAuth");
        };
        let AuthMode::OAuth2 {
            scopes,
            client_id,
            authorization_endpoint,
            token_endpoint,
        } = auth_mode
        else {
            anyhow::bail!("Plugin `{plugin_id}` does not use OAuth2");
        };

        let cid = self.resolved_oauth_client_id_with(plugin_id, &cfg, &user_cfg, client_id.as_deref());
        let csec = self.resolved_oauth_client_secret(plugin_id);
        let using_relay = self.uses_manifest_oauth_relay(
            plugin_id,
            cid.as_deref(),
            client_id.as_deref(),
            token_endpoint.as_deref(),
        );
        let effective_token_ep = if plugin_id.starts_with("google-") && !using_relay {
            Some("https://oauth2.googleapis.com/token")
        } else {
            token_endpoint.as_deref()
        };
        let effective_csec = if using_relay { None } else { csec.as_deref() };
        let clean_account = account
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        if let Some(ref acct) = clean_account {
            let _ = self.update_config(|c| {
                c.plugins
                    .entry(plugin_id.to_string())
                    .or_default()
                    .active_oauth_account = Some(acct.clone());
            });
        }
        self.append_plugin_log(
            plugin_id,
            format!(
                "Starting Chrome OAuth login (account: {})",
                clean_account.as_deref().unwrap_or("default")
            ),
        );
        self.oauth
            .start_chrome_login_for_account(
                plugin_id,
                clean_account.as_deref(),
                url,
                cfg.port,
                scopes,
                cid.as_deref(),
                effective_csec,
                authorization_endpoint.as_deref(),
                effective_token_ep,
                cfg.chrome_path.as_deref(),
            )
            .await
    }

    pub fn resolved_oauth_client_id(&self, plugin_id: &str) -> Option<String> {
        let cfg = self.config_snapshot();
        let user_cfg = cfg.plugins.get(plugin_id).cloned().unwrap_or_default();
        let manifest_cid = self
            .all_manifests_from_cfg(&cfg)
            .into_iter()
            .find(|m| m.id == plugin_id)
            .and_then(|m| match m.runtime {
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::OAuth2 { client_id, .. },
                    ..
                } => client_id,
                _ => None,
            });
        self.resolved_oauth_client_id_with(plugin_id, &cfg, &user_cfg, manifest_cid.as_deref())
    }

    fn resolved_oauth_client_id_with(
        &self,
        plugin_id: &str,
        cfg: &AppConfig,
        user_cfg: &PluginUserConfig,
        manifest_client_id: Option<&str>,
    ) -> Option<String> {
        user_cfg
            .oauth_client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                if plugin_id.starts_with("google-") {
                    cfg.plugins
                        .get("google-workspace")
                        .and_then(|c| c.oauth_client_id.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .or_else(|| self.vault.get("secret:google-workspace:OAUTH_CLIENT_ID"))
                } else {
                    None
                }
            })
            .or_else(|| {
                manifest_client_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
    }

    fn uses_manifest_oauth_relay(
        &self,
        plugin_id: &str,
        effective_cid: Option<&str>,
        manifest_cid: Option<&str>,
        token_endpoint: Option<&str>,
    ) -> bool {
        let is_non_google_direct_ep = token_endpoint
            .and_then(|ep| Url::parse(ep).ok())
            .and_then(|u| {
                u.host_str()
                    .map(|h| !h.eq_ignore_ascii_case("oauth2.googleapis.com"))
            })
            .unwrap_or(false);
        let matches_manifest_cid = match (
            effective_cid.map(str::trim).filter(|s| !s.is_empty()),
            manifest_cid.map(str::trim).filter(|s| !s.is_empty()),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        is_non_google_direct_ep && matches_manifest_cid && !self.has_oauth_client_secret(plugin_id)
    }

    pub fn resolved_oauth_client_secret(&self, plugin_id: &str) -> Option<String> {
        self.vault
            .get(&format!("oauth_client_secret:{plugin_id}"))
            .or_else(|| {
                if plugin_id.starts_with("google-") {
                    self.vault.get("secret:google-workspace:OAUTH_CLIENT_SECRET")
                } else {
                    None
                }
            })
    }

    pub fn has_oauth_client_secret(&self, plugin_id: &str) -> bool {
        self.resolved_oauth_client_secret(plugin_id).is_some()
    }

    pub fn last_plugin_error(&self, plugin_id: &str) -> Option<String> {
        self.read_plugin_errors().get(plugin_id).cloned()
    }

    pub fn plugin_auth_requirement(&self, plugin_id: &str) -> PluginAuthRequirement {
        let Some(manifest) = self
            .all_manifests()
            .into_iter()
            .find(|m| m.id == plugin_id)
        else {
            return PluginAuthRequirement::Ready;
        };

        match &manifest.runtime {
            PluginRuntime::RemoteHttp {
                auth_mode:
                    AuthMode::OAuth2 {
                        client_id,
                        token_endpoint,
                        ..
                    },
                ..
            } => {
                let has_pat = self
                    .vault
                    .get(&format!("pat:{plugin_id}"))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
                if self.vault.has_oauth_token(plugin_id) || has_pat {
                    return PluginAuthRequirement::Ready;
                }
                if plugin_id.starts_with("google-") {
                    let effective_cid = self.resolved_oauth_client_id(plugin_id);
                    let using_relay = self.uses_manifest_oauth_relay(
                        plugin_id,
                        effective_cid.as_deref(),
                        client_id.as_deref(),
                        token_endpoint.as_deref(),
                    );
                    if !using_relay
                        && (effective_cid.is_none() || !self.has_oauth_client_secret(plugin_id))
                    {
                        return PluginAuthRequirement::NeedsGoogleOAuthCredentials;
                    }
                }
                PluginAuthRequirement::NeedsOAuthLogin
            }
            PluginRuntime::RemoteHttp {
                auth_mode: AuthMode::BearerSecret { secret_key, .. }
                    | AuthMode::HeaderSecret { secret_key, .. },
                ..
            } if manifest.secret_required => {
                let configured = self
                    .vault
                    .get(&format!("secret:{plugin_id}:{secret_key}"))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
                if configured {
                    PluginAuthRequirement::Ready
                } else {
                    PluginAuthRequirement::NeedsRequiredSecret
                }
            }
            PluginRuntime::Stdio { env_keys, .. }
                if manifest.secret_required && !env_keys.is_empty() =>
            {
                let configured = env_keys.iter().any(|k| {
                    self.vault
                        .get(&format!("secret:{plugin_id}:{k}"))
                        .map(|v| !v.trim().is_empty())
                        .unwrap_or(false)
                });
                if configured {
                    PluginAuthRequirement::Ready
                } else {
                    PluginAuthRequirement::NeedsRequiredSecret
                }
            }
            _ => PluginAuthRequirement::Ready,
        }
    }

    /// Completes the OAuth callback, refreshes and indexes tools for the authenticated plugin,
    /// clears or records any refresh error, and notifies listeners.
    pub async fn complete_oauth_callback(
        &self,
        code: &str,
        oauth_state: &str,
    ) -> Result<(String, std::result::Result<usize, String>)> {
        let plugin_id = self.oauth.handle_callback(code, oauth_state).await?;
        let refresh_res = match self.refresh_plugin_tools(&plugin_id).await {
            Ok(count) => Ok(count),
            Err(err) => {
                let msg = err.to_string();
                tracing::warn!("Tool refresh after OAuth callback `{plugin_id}`: {msg}");
                self.plugin_errors
                    .write()
                    .unwrap()
                    .insert(plugin_id.clone(), msg.clone());
                Err(msg)
            }
        };
        self.notify_plugins_changed();
        Ok((plugin_id, refresh_res))
    }

    /// Handles an incoming MCP JSON-RPC 2.0 request (Streamable HTTP `/mcp` & `waystone.exe stdio`).
    pub async fn handle_rpc(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        // Notifications have no id and expect no JSON-RPC response.
        let is_notification = req.id.is_none() || req.method.starts_with("notifications/");
        let id = req.id.clone();

        if req.jsonrpc != "2.0" {
            if is_notification {
                return None;
            }
            return Some(JsonRpcResponse::err(
                id,
                -32600,
                "Invalid Request: `jsonrpc` must be \"2.0\"",
            ));
        }

        let result: Result<Value> = match req.method.as_str() {
            "initialize" => {
                let requested_ver = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(|v| v.as_str())
                    .map(str::trim);
                let negotiated_ver = requested_ver
                    .filter(|v| matches!(*v, "2025-06-18" | "2025-03-26" | "2024-11-05"))
                    .unwrap_or("2025-03-26");
                Ok(json!({
                    "protocolVersion": negotiated_ver,
                    "capabilities": {
                        "tools": { "listChanged": true },
                        "prompts": { "listChanged": true },
                        "resources": { "subscribe": false, "listChanged": true },
                        "experimental": {
                            "io.modelcontextprotocol/skills": { "directoryRead": true }
                        }
                    },
                    "serverInfo": {
                        "name": "Waystone",
                        "version": waystone_core::WAYSTONE_RELEASE_VERSION
                    },
                    "instructions": self.build_mcp_instructions()
                }))
            }
            "ping" => Ok(json!({})),
            "notifications/initialized" => return None,
            "tools/list" => Ok(json!({ "tools": gateway_meta_tools_for(&self.enabled_manifests()) })),
            "tools/call" => {
                let params = req.params.unwrap_or(Value::Null);
                let Some(params_obj) = params.as_object() else {
                    return Some(JsonRpcResponse::err(
                        id,
                        -32602,
                        "Invalid params: expected JSON object for `tools/call`",
                    ));
                };
                let Some(name) = params_obj
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                else {
                    return Some(JsonRpcResponse::err(
                        id,
                        -32602,
                        "Invalid params: `name` must be a non-empty string",
                    ));
                };
                let args = params_obj
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let call_res = self.handle_meta_tool_call(name, args).await;
                Ok(serde_json::to_value(call_res).unwrap_or(Value::Null))
            }
            "prompts/list" => {
                let list = self.list_active_skills_for_rpc();
                let prompts: Vec<Value> = list
                    .items
                    .into_iter()
                    .map(|s| {
                        json!({
                            "name": s.qualified_name,
                            "description": s.description,
                            "arguments": []
                        })
                    })
                    .collect();
                Ok(json!({ "prompts": prompts }))
            }
            "prompts/get" => {
                let name = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match self.skills.resolve_qualified_name(name) {
                    Ok(SkillResolution::Found(resolved)) => {
                        match self.skills.get_skill(&resolved, true, true) {
                            Ok(Some(detail)) => {
                                let raw = detail.content.unwrap_or_default();
                                let body = strip_frontmatter_body(&raw);
                                Ok(json!({
                                    "description": detail.description,
                                    "messages": [{
                                        "role": "user",
                                        "content": {
                                            "type": "text",
                                            "text": body
                                        }
                                    }]
                                }))
                            }
                            Ok(None) => Err(anyhow::anyhow!("Prompt skill not found: {name}")),
                            Err(e) => Err(e),
                        }
                    }
                    Ok(SkillResolution::Ambiguous(cands)) => Err(anyhow::anyhow!(
                        "Prompt `{name}` is ambiguous: {}",
                        cands.join(", ")
                    )),
                    Ok(SkillResolution::NotFound) => {
                        Err(anyhow::anyhow!("Prompt skill not found: {name}"))
                    }
                    Err(e) => Err(e),
                }
            }
            "skills/list" => {
                let list = self.list_active_skills_for_rpc();
                let skills: Vec<Value> = list
                    .items
                    .into_iter()
                    .map(|s| {
                        let files_manifest: Vec<Value> = self
                            .db
                            .with_conn(|c| Database::get_skill_files(c, &s.qualified_name))
                            .unwrap_or_default()
                            .into_iter()
                            .map(|f| {
                                json!({
                                    "uri": format!("skill://{}/{}", s.qualified_name, f.rel_path),
                                    "relPath": f.rel_path,
                                    "sizeBytes": f.size_bytes,
                                    "sha256": f.sha256
                                })
                            })
                            .collect();
                        json!({
                            "uri": format!("skill://{}/SKILL.md", s.qualified_name),
                            "name": s.name,
                            "qualifiedName": s.qualified_name,
                            "description": s.description,
                            "owner": s.owner,
                            "resources": files_manifest
                        })
                    })
                    .collect();
                Ok(json!({ "skills": skills }))
            }
            "skills/get" => {
                let raw_name = req
                    .params
                    .as_ref()
                    .and_then(|p| {
                        p.get("uri")
                            .or_else(|| p.get("qualifiedName"))
                            .or_else(|| p.get("qualified_name"))
                            .or_else(|| p.get("name"))
                    })
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let stripped = raw_name.strip_prefix("skill://").unwrap_or(raw_name);
                let normalized = stripped.strip_suffix("/SKILL.md").unwrap_or(stripped);
                match self.skills.resolve_qualified_name(normalized) {
                    Ok(SkillResolution::Found(resolved)) => {
                        match self.skills.get_skill(&resolved, true, true) {
                            Ok(Some(detail)) => Ok(json!({
                                "uri": format!("skill://{}/SKILL.md", detail.qualified_name),
                                "name": detail.name,
                                "qualifiedName": detail.qualified_name,
                                "description": detail.description,
                                "owner": detail.owner,
                                "content": detail.content.unwrap_or_default(),
                                "resources": detail.files
                            })),
                            Ok(None) => Err(anyhow::anyhow!("Skill not found: {raw_name}")),
                            Err(e) => Err(e),
                        }
                    }
                    Ok(SkillResolution::Ambiguous(cands)) => Err(anyhow::anyhow!(
                        "Skill `{raw_name}` is ambiguous: {}",
                        cands.join(", ")
                    )),
                    Ok(SkillResolution::NotFound) => {
                        Err(anyhow::anyhow!("Skill not found: {raw_name}"))
                    }
                    Err(e) => Err(e),
                }
            }
            "resources/list" => {
                let list = self.list_active_skills_for_rpc();
                let mut resources: Vec<Value> = Vec::new();
                for s in list.items {
                    resources.push(json!({
                        "uri": format!("skill://{}/SKILL.md", s.qualified_name),
                        "name": s.qualified_name,
                        "description": s.description,
                        "mimeType": "text/markdown"
                    }));
                    if let Ok(files) = self
                        .db
                        .with_conn(|c| Database::get_skill_files(c, &s.qualified_name))
                    {
                        for f in files {
                            resources.push(json!({
                                "uri": format!("skill://{}/{}", s.qualified_name, f.rel_path),
                                "name": format!("{}/{}", s.qualified_name, f.rel_path),
                                "mimeType": "text/plain"
                            }));
                        }
                    }
                }
                Ok(json!({ "resources": resources }))
            }
            "resources/read" => {
                let uri = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("uri"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                self.read_skill_resource_uri(uri)
            }
            "resources/directory/read" => {
                let uri = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("uri"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let stripped = uri
                    .strip_prefix("skill://")
                    .unwrap_or(uri)
                    .trim_end_matches('/');
                let q = stripped.strip_suffix("/SKILL.md").unwrap_or(stripped);
                match self.skills.resolve_qualified_name(q) {
                    Ok(SkillResolution::Found(resolved)) => {
                        match self.skills.get_skill(&resolved, false, false) {
                            Ok(Some(detail)) => {
                                let mut entries = vec![json!({
                                    "uri": format!("skill://{}/SKILL.md", detail.qualified_name),
                                    "name": "SKILL.md",
                                    "type": "file"
                                })];
                                for f in detail.files {
                                    entries.push(json!({
                                        "uri": format!("skill://{}/{}", detail.qualified_name, f.rel_path),
                                        "name": f.rel_path,
                                        "sizeBytes": f.size_bytes,
                                        "type": "file"
                                    }));
                                }
                                Ok(json!({ "entries": entries }))
                            }
                            Ok(None) => Err(anyhow::anyhow!("Skill directory not found: {uri}")),
                            Err(e) => Err(e),
                        }
                    }
                    Ok(SkillResolution::Ambiguous(cands)) => Err(anyhow::anyhow!(
                        "Skill `{uri}` is ambiguous: {}",
                        cands.join(", ")
                    )),
                    Ok(SkillResolution::NotFound) => {
                        Err(anyhow::anyhow!("Skill directory not found: {uri}"))
                    }
                    Err(e) => Err(e),
                }
            }
            other => {
                if is_notification {
                    return None;
                }
                return Some(JsonRpcResponse::err(
                    id,
                    -32601,
                    format!("Method not found: {other}"),
                ));
            }
        };

        if is_notification {
            return None;
        }

        match result {
            Ok(val) => Some(JsonRpcResponse::ok(id, val)),
            Err(err) => Some(JsonRpcResponse::err(id, -32603, err.to_string())),
        }
    }

    fn list_active_skills_for_rpc(&self) -> waystone_skills::SkillListResponse {
        self.skills
            .list_skills(&SkillListQuery {
                filter: SkillFilter {
                    available_only: Some(true),
                    ..Default::default()
                },
                page: 1,
                page_size: 100,
                ..Default::default()
            })
            .unwrap_or_else(|_| waystone_skills::SkillListResponse {
                items: vec![],
                total: 0,
                page: 1,
                page_size: 100,
                has_more: false,
                freshness: waystone_core::CatalogFreshness {
                    indexed_at: Utc::now().to_rfc3339(),
                    catalog_revision: 1,
                    stale: false,
                    sources_count: 0,
                },
            })
    }

    fn read_skill_resource_uri(&self, uri: &str) -> Result<Value> {
        let stripped = uri.strip_prefix("skill://").unwrap_or(uri);
        let base_qname = stripped.strip_suffix("/SKILL.md").unwrap_or(stripped);

        if let Ok(SkillResolution::Found(resolved)) = self.skills.resolve_qualified_name(base_qname) {
            return match self.skills.get_skill(&resolved, true, true) {
                Ok(Some(detail)) => Ok(json!({
                    "contents": [{
                        "uri": format!("skill://{}", detail.qualified_name),
                        "mimeType": "text/markdown",
                        "text": detail.content.unwrap_or_default()
                    }]
                })),
                Ok(None) => Err(anyhow::anyhow!("Skill resource not found: {base_qname}")),
                Err(e) => Err(e),
            };
        }

        // Check supporting file URI pattern: `skill://<owner>/<name>/<rel_path>`
        let parts: Vec<&str> = stripped.splitn(3, '/').collect();
        if parts.len() == 3 {
            let candidate_qname = format!("{}/{}", parts[0], parts[1]);
            let rel_path = parts[2];
            if let Ok(SkillResolution::Found(resolved)) =
                self.skills.resolve_qualified_name(&candidate_qname)
            {
                if let Some(text) = self.skills.read_skill_file(&resolved, rel_path)? {
                    return Ok(json!({
                        "contents": [{
                            "uri": format!("skill://{resolved}/{rel_path}"),
                            "mimeType": "text/plain",
                            "text": text
                        }]
                    }));
                }
            }
        }

        match self.skills.resolve_qualified_name(base_qname) {
            Ok(SkillResolution::Ambiguous(cands)) => Err(anyhow::anyhow!(
                "Skill resource `{base_qname}` is ambiguous: {}",
                cands.join(", ")
            )),
            _ => Err(anyhow::anyhow!("Skill resource not found: {base_qname}")),
        }
    }

    pub(crate) fn handle_skill_search(&self, args: &Value, default_limit: usize) -> std::result::Result<Value, String> {
        let query_str = args
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let category = args
            .get("category")
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        let owner = args
            .get("owner")
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        let plugin = match args.get("plugin").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => {
                let Some(s) = v.as_str() else {
                    return Err("Invalid argument `plugin`: expected string".into());
                };
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_ascii_lowercase())
                }
            }
        };
        let sort = match args.get("sort").and_then(|v| v.as_str()) {
            Some("usage") => SortBy::Usage,
            _ => SortBy::Name,
        };
        let available_only = match args.get("available_only").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => {
                let Some(b) = v.as_bool() else {
                    return Err("Invalid argument `available_only`: expected boolean".into());
                };
                Some(b)
            }
        };
        let page = match args.get("page").filter(|v| !v.is_null()) {
            None => 1usize,
            Some(v) => {
                let Some(p) = v.as_i64() else {
                    return Err("Invalid argument `page`: expected integer >= 1".into());
                };
                if p < 1 {
                    return Err("Invalid argument `page`: must be >= 1".into());
                }
                p as usize
            }
        };
        let limit = match args
            .get("skill_limit")
            .or_else(|| args.get("limit"))
            .filter(|v| !v.is_null())
        {
            None => default_limit,
            Some(v) => {
                let Some(n) = v.as_i64() else {
                    return Err(
                        "Invalid argument `limit`: expected integer between 1 and 50".into(),
                    );
                };
                if !(1..=50).contains(&n) {
                    return Err(format!(
                        "Invalid argument `limit`: {n} is out of range (expected integer between 1 and 50). Enabled plugins: {}",
                        self.enabled_plugin_ids().join(", ")
                    ));
                }
                n as usize
            }
        };

        let filter = SkillFilter {
            q: query_str,
            tags,
            category,
            owner,
            plugin,
            source: None,
            available_only,
        };
        let list_q = SkillListQuery {
            filter: filter.clone(),
            sort,
            order: None,
            page,
            page_size: limit,
        };

        match self.skills.list_skills(&list_q) {
            Ok(list) => {
                let compact_skills: Vec<Value> = list
                    .items
                    .into_iter()
                    .map(|s| {
                        json!({
                            "qualified_name": s.qualified_name,
                            "description": truncate_description(&s.description, 160),
                        })
                    })
                    .collect();
                Ok(json!({
                    "skills": compact_skills,
                    "total": list.total,
                    "page": list.page,
                    "page_size": list.page_size,
                    "has_more": list.has_more,
                }))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    async fn handle_meta_tool_call(&self, name: &str, args: Value) -> McpCallToolResult {
        let start = Instant::now();
        match name {
            "search_tools" => {
                let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                let kind = args
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("all");
                if !matches!(kind, "all" | "tools" | "skills") {
                    return McpCallToolResult::error(
                        "Invalid argument `kind`: expected \"all\", \"tools\", or \"skills\"",
                    );
                }
                let plugin_filter = match args.get("plugin").filter(|v| !v.is_null()) {
                    None => None,
                    Some(v) => {
                        let Some(s) = v.as_str() else {
                            return McpCallToolResult::error(
                                "Invalid argument `plugin`: expected string",
                            );
                        };
                        let trimmed = s.trim();
                        if trimmed.is_empty() {
                            None
                        } else {
                            Some(trimmed)
                        }
                    }
                };
                let parsed_limit = match args.get("limit").filter(|v| !v.is_null()) {
                    None => None,
                    Some(v) => {
                        let Some(n) = v.as_i64() else {
                            return McpCallToolResult::error(
                                "Invalid argument `limit`: expected integer between 1 and 50",
                            );
                        };
                        if !(1..=50).contains(&n) {
                            return McpCallToolResult::error(format!(
                                "Invalid argument `limit`: {n} is out of range (expected integer between 1 and 50). Enabled plugins: {}",
                                self.enabled_plugin_ids().join(", ")
                            ));
                        }
                        Some(n as usize)
                    }
                };
                if let Some(v) = args.get("skill_limit").filter(|v| !v.is_null()) {
                    let Some(n) = v.as_i64() else {
                        return McpCallToolResult::error(
                            "Invalid argument `skill_limit`: expected integer between 1 and 50",
                        );
                    };
                    if !(1..=50).contains(&n) {
                        return McpCallToolResult::error(
                            "Invalid argument `skill_limit`: expected integer between 1 and 50",
                        );
                    }
                }
                let schema_format = match args.get("schema_format").filter(|v| !v.is_null()) {
                    Some(v) => {
                        let Some(s) = v.as_str() else {
                            return McpCallToolResult::error(
                                "Invalid argument `schema_format`: expected \"ts\", \"json\", or \"none\"",
                            );
                        };
                        match s.trim() {
                            "ts" => SchemaFormat::Ts,
                            "json" => SchemaFormat::Json,
                            "none" => SchemaFormat::None,
                            other => {
                                return McpCallToolResult::error(format!(
                                    "Invalid argument `schema_format`: `{other}` (expected \"ts\", \"json\", or \"none\")"
                                ));
                            }
                        }
                    }
                    None => match args.get("include_schema").and_then(|v| v.as_bool()) {
                        Some(true) => SchemaFormat::Json,
                        Some(false) => SchemaFormat::None,
                        None => SchemaFormat::Ts,
                    },
                };

                if kind == "skills" {
                    let res = self.handle_skill_search(&args, parsed_limit.unwrap_or(20));
                    let ms = start.elapsed().as_millis() as i64;
                    return match res {
                        Ok(mut val) => {
                            if let Some(obj) = val.as_object_mut() {
                                let skill_count = obj
                                    .get("skills")
                                    .and_then(|v| v.as_array())
                                    .map(|a| a.len())
                                    .unwrap_or(0);
                                let skills_total =
                                    obj.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
                                obj.insert("query".into(), json!(query));
                                obj.insert("kind".into(), json!("skills"));
                                obj.insert("skill_count".into(), json!(skill_count));
                                obj.insert("skills_total".into(), json!(skills_total));
                            }
                            let _ = self.db.log_audit(
                                "search_tools",
                                if query.trim().is_empty() { "*" } else { query },
                                plugin_filter,
                                ms,
                                true,
                                "ok",
                            );
                            McpCallToolResult::json_text(&val)
                        }
                        Err(err) => {
                            let _ = self.db.log_audit(
                                "search_tools",
                                if query.trim().is_empty() { "*" } else { query },
                                plugin_filter,
                                ms,
                                false,
                                &err,
                            );
                            McpCallToolResult::error(err)
                        }
                    };
                }

                let tool_limit = parsed_limit.unwrap_or(5);
                if kind == "tools" {
                    let res = self.search_tools_with_format(
                        query,
                        plugin_filter,
                        tool_limit,
                        schema_format,
                    );
                    let ms = start.elapsed().as_millis() as i64;
                    return match res {
                        Ok(mut val) => {
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert("kind".into(), json!("tools"));
                            }
                            let _ = self.db.log_audit(
                                "search_tools",
                                query,
                                plugin_filter,
                                ms,
                                true,
                                "ok",
                            );
                            McpCallToolResult::json_text(&val)
                        }
                        Err(err) => {
                            let _ = self.db.log_audit(
                                "search_tools",
                                query,
                                plugin_filter,
                                ms,
                                false,
                                &err.to_string(),
                            );
                            McpCallToolResult::error(err.to_string())
                        }
                    };
                }

                // kind == "all": search both MCP tools and Skills in one call.
                let has_skill_filters = args
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .is_some_and(|a| !a.is_empty())
                    || args.get("category").and_then(|v| v.as_str()).is_some()
                    || args.get("owner").and_then(|v| v.as_str()).is_some()
                    || args.get("available_only").is_some_and(|v| !v.is_null());

                let mut payload = if !query.trim().is_empty() || plugin_filter.is_some() {
                    match self.search_tools_with_format(
                        query,
                        plugin_filter,
                        tool_limit,
                        schema_format,
                    ) {
                        Ok(val) => val,
                        Err(err) => {
                            let ms = start.elapsed().as_millis() as i64;
                            let _ = self.db.log_audit(
                                "search_tools",
                                query,
                                plugin_filter,
                                ms,
                                false,
                                &err.to_string(),
                            );
                            return McpCallToolResult::error(err.to_string());
                        }
                    }
                } else if has_skill_filters {
                    json!({
                        "query": query,
                        "count": 0,
                        "tools": []
                    })
                } else {
                    let err = self
                        .search_tools_with_format(query, plugin_filter, tool_limit, schema_format)
                        .unwrap_err();
                    let ms = start.elapsed().as_millis() as i64;
                    let _ = self.db.log_audit(
                        "search_tools",
                        query,
                        plugin_filter,
                        ms,
                        false,
                        &err.to_string(),
                    );
                    return McpCallToolResult::error(err.to_string());
                };

                let skill_default_limit = args
                    .get("skill_limit")
                    .and_then(|v| v.as_i64())
                    .map(|n| n as usize)
                    .unwrap_or(5);
                let mut skill_args = args.clone();
                if let Some(obj) = skill_args.as_object_mut() {
                    if obj.get("skill_limit").is_none() {
                        obj.remove("limit");
                    }
                }
                match self.handle_skill_search(&skill_args, skill_default_limit) {
                    Ok(skill_val) => {
                        if let Some(obj) = payload.as_object_mut() {
                            let skills_arr = skill_val
                                .get("skills")
                                .cloned()
                                .unwrap_or_else(|| json!([]));
                            let skill_count = skills_arr
                                .as_array()
                                .map(|a| a.len())
                                .unwrap_or(0);
                            let skills_total = skill_val
                                .get("total")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            obj.insert("kind".into(), json!("all"));
                            if skill_count > 0 {
                                obj.insert("skill_count".into(), json!(skill_count));
                                obj.insert("skills_total".into(), json!(skills_total));
                                obj.insert("skills".into(), skills_arr);
                            }
                        }
                        let ms = start.elapsed().as_millis() as i64;
                        let _ = self.db.log_audit(
                            "search_tools",
                            if query.trim().is_empty() { "*" } else { query },
                            plugin_filter,
                            ms,
                            true,
                            "ok",
                        );
                        McpCallToolResult::json_text(&payload)
                    }
                    Err(err) => {
                        let ms = start.elapsed().as_millis() as i64;
                        let _ = self.db.log_audit(
                            "search_tools",
                            query,
                            plugin_filter,
                            ms,
                            false,
                            &err,
                        );
                        McpCallToolResult::error(err)
                    }
                }
            }
            "call_tool" => {
                let code_opt = args
                    .get("code")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let tool_name = args
                    .get("name")
                    .or_else(|| args.get("tool"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if let Some(code) = code_opt {
                    if !tool_name.trim().is_empty() {
                        return McpCallToolResult::error(
                            "Provide either `name` (single-call mode) or `code` (Code Mode), not both.",
                        );
                    }
                    return self.execute_code(code, CodeExecLimits::default()).await;
                }
                let tool_args = args
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let raw_output = args.get("raw").and_then(|v| v.as_bool()).unwrap_or(false);
                let out = self.call_discovered_tool_inner(tool_name, tool_args).await;
                if raw_output {
                    out
                } else {
                    self.scratchpad.guard_single_call_result(tool_name, out)
                }
            }
            "search_skills" => {
                let ms = start.elapsed().as_millis() as i64;
                let msg = "Gateway tool `search_skills` has been retired. Use `search_tools` with `kind: \"skills\"` instead.";
                let _ = self.db.log_audit("search_skills", "*", None, ms, false, msg);
                McpCallToolResult::error(msg)
            }
            "get_skill" => {
                let ms = start.elapsed().as_millis() as i64;
                let msg = "Gateway tool `get_skill` has been retired. Use `call_tool` with `name: \"skill:<qualified_name>\"` or `waystone__load_skill` instead.";
                let _ = self.db.log_audit("get_skill", "*", None, ms, false, msg);
                McpCallToolResult::error(msg)
            }
            "load_skill" => {
                let raw_qname = args
                    .get("qualified_name")
                    .or_else(|| args.get("qualifiedName"))
                    .or_else(|| args.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let include_files = args
                    .get("include_files")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.execute_load_skill(raw_qname, include_files)
            }
            "add_tool" | "mcp-add" => self.execute_add_tool(args).await,
            "remove_tool" | "mcp-remove" => self.execute_remove_tool(args).await,
            other => McpCallToolResult::error(format!(
                "Unknown gateway tool `{other}`. Call `search_tools` to discover upstream MCP tools or `call_tool` to execute one."
            )),
        }
    }

    pub(crate) fn execute_load_skill(
        &self,
        raw_qname: &str,
        include_files: bool,
    ) -> McpCallToolResult {
        let start = Instant::now();
        let ms = || start.elapsed().as_millis() as i64;
        match self.skills.resolve_qualified_name(raw_qname) {
            Ok(SkillResolution::Found(resolved_qname)) => {
                match self.skills.get_skill(&resolved_qname, true, true) {
                    Ok(Some(detail)) => {
                        let _ = self.db.log_audit(
                            "load_skill",
                            &resolved_qname,
                            detail.plugin_id.as_deref(),
                            ms(),
                            true,
                            "ok",
                        );
                        let raw = detail.content.as_deref().unwrap_or("");
                        let body = strip_frontmatter_body(raw);
                        let mut md = format!("# {resolved_qname}\n\n{body}");
                        if !detail.files.is_empty() {
                            if include_files {
                                for f in &detail.files {
                                    if let Ok(Some(text)) =
                                        self.skills.read_skill_file(&resolved_qname, &f.rel_path)
                                    {
                                        md.push_str(&format!("\n\n---\n## File: {}\n\n{}", f.rel_path, text));
                                    }
                                }
                            } else {
                                let names: Vec<&str> =
                                    detail.files.iter().map(|f| f.rel_path.as_str()).collect();
                                md.push_str(&format!(
                                    "\n\n---\nFiles (pass include_files: true to read): {}",
                                    names.join(", ")
                                ));
                            }
                        }
                        McpCallToolResult::text(md)
                    }
                    Ok(None) => {
                        let _ = self
                            .db
                            .log_audit("load_skill", raw_qname, None, ms(), false, "not found");
                        McpCallToolResult::error(format!("Skill `{raw_qname}` not found"))
                    }
                    Err(e) => {
                        let _ = self.db.log_audit(
                            "load_skill",
                            raw_qname,
                            None,
                            ms(),
                            false,
                            &e.to_string(),
                        );
                        McpCallToolResult::error(e.to_string())
                    }
                }
            }
            Ok(SkillResolution::Ambiguous(candidates)) => {
                let msg = format!(
                    "Skill `{raw_qname}` is ambiguous; specify one of: {}",
                    candidates.join(", ")
                );
                let _ = self
                    .db
                    .log_audit("load_skill", raw_qname, None, ms(), false, &msg);
                McpCallToolResult::error(msg)
            }
            Ok(SkillResolution::NotFound) => {
                let _ = self
                    .db
                    .log_audit("load_skill", raw_qname, None, ms(), false, "not found");
                McpCallToolResult::error(format!(
                    "Skill `{raw_qname}` not found. Call `search_tools` first."
                ))
            }
            Err(e) => {
                let _ = self.db.log_audit(
                    "load_skill",
                    raw_qname,
                    None,
                    ms(),
                    false,
                    &e.to_string(),
                );
                McpCallToolResult::error(e.to_string())
            }
        }
    }

    pub(crate) async fn execute_add_tool(&self, args: Value) -> McpCallToolResult {
        let start = Instant::now();
        let target = args
            .get("name")
            .or_else(|| args.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        match self.handle_add_tool(args).await {
            Ok(val) => {
                let ms = start.elapsed().as_millis() as i64;
                let pid = val.get("plugin_id").and_then(|v| v.as_str());
                let _ = self.db.log_audit("add_tool", &target, pid, ms, true, "ok");
                McpCallToolResult::json_text(&val)
            }
            Err(err) => {
                let ms = start.elapsed().as_millis() as i64;
                let _ = self
                    .db
                    .log_audit("add_tool", &target, None, ms, false, &err.to_string());
                McpCallToolResult::error(err.to_string())
            }
        }
    }

    pub(crate) async fn execute_remove_tool(&self, args: Value) -> McpCallToolResult {
        let start = Instant::now();
        let target = args
            .get("name")
            .or_else(|| args.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        match self.handle_remove_tool(args).await {
            Ok(val) => {
                let ms = start.elapsed().as_millis() as i64;
                let pid = val.get("plugin_id").and_then(|v| v.as_str());
                let _ = self.db.log_audit("remove_tool", &target, pid, ms, true, "ok");
                McpCallToolResult::json_text(&val)
            }
            Err(err) => {
                let ms = start.elapsed().as_millis() as i64;
                let _ = self
                    .db
                    .log_audit("remove_tool", &target, None, ms, false, &err.to_string());
                McpCallToolResult::error(err.to_string())
            }
        }
    }

    pub fn search_tools(
        &self,
        query: &str,
        plugin_filter: Option<&str>,
        limit: usize,
        include_schema: bool,
    ) -> Result<Value> {
        let fmt = if include_schema {
            SchemaFormat::Json
        } else {
            SchemaFormat::None
        };
        self.search_tools_with_format(query, plugin_filter, limit, fmt)
    }

    pub fn search_tools_with_format(
        &self,
        query: &str,
        plugin_filter: Option<&str>,
        limit: usize,
        schema_format: SchemaFormat,
    ) -> Result<Value> {
        let enabled = self.enabled_plugin_ids();
        if query.trim().is_empty() && plugin_filter.is_none() {
            anyhow::bail!(
                "Provide a non-empty `query`, specify `plugin`, or pass `kind: \"skills\"` to browse skills. Enabled plugins: {}",
                if enabled.is_empty() {
                    "(none)".to_string()
                } else {
                    enabled.join(", ")
                }
            );
        }
        let target_plugins: Vec<String> = match plugin_filter {
            Some(p) => enabled
                .into_iter()
                .filter(|id| id.eq_ignore_ascii_case(p))
                .collect(),
            None => enabled,
        };
        let mut tools: Vec<ToolRecord> = self
            .db
            .list_tools_for_plugins(&target_plugins)?
            .into_iter()
            .filter(|t| self.is_tool_blocked(&t.plugin_id, &t.tool_name).is_none())
            .collect();
        if plugin_filter
            .map(|p| p.eq_ignore_ascii_case("waystone"))
            .unwrap_or(true)
        {
            tools.extend(waystone_builtin_control_tools());
        }

        let cfg_snap = self.config_snapshot();
        let cat_by_plugin: HashMap<String, String> = self
            .all_manifests_from_cfg(&cfg_snap)
            .into_iter()
            .map(|m| (m.id, m.category))
            .collect();
        let tag_lists: Vec<Vec<String>> = tools
            .iter()
            .map(|t| {
                let mut tags = vec![t.plugin_id.clone(), t.tool_name.clone()];
                if let Some(cat) = cat_by_plugin.get(&t.plugin_id) {
                    if !cat.is_empty() {
                        tags.push(cat.clone());
                    }
                }
                if t.plugin_id == "waystone" {
                    tags.push("gateway".to_string());
                    tags.push("plugin".to_string());
                    tags.push("mcp".to_string());
                }
                tags
            })
            .collect();
        let candidates: Vec<SearchCandidate<'_>> = tools
            .iter()
            .enumerate()
            .map(|(i, t)| SearchCandidate {
                id: &t.qualified_name,
                name: &t.tool_name,
                description: &t.description,
                tags: &tag_lists[i],
            })
            .collect();

        let mut hits = rank_documents(query, &candidates, limit);
        if plugin_filter.is_none() && !query.trim().is_empty() && hits.len() > 1 {
            let cutoff = hits[0].score * 0.30;
            let mut idx = 1;
            while idx < hits.len() {
                if hits[idx].score >= cutoff {
                    idx += 1;
                } else {
                    break;
                }
            }
            hits.truncate(idx);
        }
        let by_id: HashMap<&str, &ToolRecord> = tools
            .iter()
            .map(|t| (t.qualified_name.as_str(), t))
            .collect();

        let results: Vec<Value> = hits
            .into_iter()
            .filter_map(|h| {
                let rec = by_id.get(h.id.as_str())?;
                let mut obj = json!({
                    "qualified_name": rec.qualified_name,
                    "description": truncate_description(&rec.description, 160),
                });
                match schema_format {
                    SchemaFormat::Ts => {
                        obj["signature"] =
                            json!(render_tool_ts_signature(&rec.qualified_name, &rec.input_schema));
                    }
                    SchemaFormat::Json => {
                        obj["input_schema"] = rec.input_schema.clone();
                    }
                    SchemaFormat::None => {}
                }
                Some(obj)
            })
            .collect();

        let unindexed: Vec<Value> = target_plugins
            .iter()
            .filter(|pid| !tools.iter().any(|t| t.plugin_id == **pid))
            .map(|pid| {
                let err = self.read_plugin_errors().get(pid).cloned();
                json!({
                    "plugin_id": pid,
                    "last_error": err
                })
            })
            .collect();

        let mut payload = json!({
            "query": query,
            "count": results.len(),
            "tools": results
        });
        if !unindexed.is_empty() {
            payload["unindexed_enabled_plugins"] = json!(unindexed);
        }
        Ok(payload)
    }

    pub async fn call_discovered_tool(&self, raw_name: &str, arguments: Value) -> McpCallToolResult {
        self.call_discovered_tool_inner(raw_name, arguments).await
    }

    pub(crate) async fn call_discovered_tool_inner(
        &self,
        raw_name: &str,
        arguments: Value,
    ) -> McpCallToolResult {
        let trimmed = raw_name.trim();
        if let Some(skill_qname) = trimmed.strip_prefix("skill:") {
            let include_files = arguments
                .get("include_files")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            return self.execute_load_skill(skill_qname.trim(), include_files);
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "waystone__load_skill" | "waystone:load_skill" => {
                let qname = arguments
                    .get("qualified_name")
                    .or_else(|| arguments.get("qualifiedName"))
                    .or_else(|| arguments.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let include_files = arguments
                    .get("include_files")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                return self.execute_load_skill(qname, include_files);
            }
            "waystone__add_plugin"
            | "waystone:add_plugin"
            | "waystone__add_tool"
            | "waystone:add_tool" => {
                return self.execute_add_tool(arguments).await;
            }
            "waystone__remove_plugin"
            | "waystone:remove_plugin"
            | "waystone__remove_tool"
            | "waystone:remove_tool" => {
                return self.execute_remove_tool(arguments).await;
            }
            _ => {}
        }

        let start = Instant::now();
        let resolved = match self.resolve_tool_target(raw_name) {
            Ok(pair) => pair,
            Err(err) => {
                let ms = start.elapsed().as_millis() as i64;
                let _ = self.db.log_audit("call_tool", raw_name, None, ms, false, &err.to_string());
                return McpCallToolResult::error(err.to_string());
            }
        };

        let (plugin_id, tool_name) = resolved;
        let cfg = self.config_snapshot();
        let Some(manifest) = self
            .all_manifests_from_cfg(&cfg)
            .into_iter()
            .find(|m| m.id == plugin_id)
        else {
            return McpCallToolResult::error(format!("Plugin `{plugin_id}` not found"));
        };

        if !cfg.is_plugin_enabled(&manifest.id, manifest.default_enabled) {
            return McpCallToolResult::error(format!(
                "Plugin `{}` is currently disabled in Waystone. Enable it in the Plugins tab first.",
                manifest.id
            ));
        }

        if let Some(reason) = self.is_tool_blocked(&manifest.id, &tool_name) {
            let ms = start.elapsed().as_millis() as i64;
            self.append_plugin_log(&manifest.id, format!("Blocked `{tool_name}`: {reason}"));
            let _ = self.db.log_audit(
                "call_tool",
                &format!("{plugin_id}__{tool_name}"),
                Some(&plugin_id),
                ms,
                false,
                &reason,
            );
            return McpCallToolResult::error(reason);
        }

        if let Ok(plugin_tools) = self.db.list_tools_for_plugins(std::slice::from_ref(&plugin_id)) {
            if let Some(rec) = plugin_tools.into_iter().find(|t| t.tool_name == tool_name) {
                if let Err(err) = validate_arguments_against_schema(&rec.input_schema, &arguments) {
                    let msg = format!("Invalid arguments for `{plugin_id}__{tool_name}`: {err}");
                    let ms = start.elapsed().as_millis() as i64;
                    let _ = self.db.log_audit(
                        "call_tool",
                        &format!("{plugin_id}__{tool_name}"),
                        Some(&plugin_id),
                        ms,
                        false,
                        &msg,
                    );
                    return McpCallToolResult::error(msg);
                }
            }
        }

        let user_cfg = cfg.plugins.get(&manifest.id).cloned().unwrap_or_default();

        let res = self
            .invoke_plugin_tool(&manifest, &user_cfg, &tool_name, arguments)
            .await;

        let ms = start.elapsed().as_millis() as i64;
        match res {
            Ok(out) => {
                self.append_plugin_log(
                    &plugin_id,
                    format!(
                        "tools/call `{tool_name}` {} ({ms}ms)",
                        if out.is_error { "returned error" } else { "ok" }
                    ),
                );
                let _ = self.db.log_audit(
                    "call_tool",
                    &format!("{plugin_id}__{tool_name}"),
                    Some(&plugin_id),
                    ms,
                    !out.is_error,
                    if out.is_error { "tool error" } else { "ok" },
                );
                out
            }
            Err(err) => {
                self.append_plugin_log(&plugin_id, format!("tools/call `{tool_name}` failed: {err}"));
                self.write_plugin_errors()
                    .insert(plugin_id.clone(), err.to_string());
                let _ = self.db.log_audit(
                    "call_tool",
                    &format!("{plugin_id}__{tool_name}"),
                    Some(&plugin_id),
                    ms,
                    false,
                    &err.to_string(),
                );
                McpCallToolResult::error(err.to_string())
            }
        }
    }

    /// Executes a tool directly from the GUI Playground (bypasses approval prompt).
    pub async fn test_tool_call(
        &self,
        plugin_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> (McpCallToolResult, i64) {
        let start = Instant::now();
        let cfg = self.config_snapshot();
        let Some(manifest) = self
            .all_manifests_from_cfg(&cfg)
            .into_iter()
            .find(|m| m.id == plugin_id)
        else {
            return (
                McpCallToolResult::error(format!("Plugin `{plugin_id}` not found")),
                0,
            );
        };
        let user_cfg = cfg.plugins.get(plugin_id).cloned().unwrap_or_default();
        let res = self
            .invoke_plugin_tool(&manifest, &user_cfg, tool_name, arguments)
            .await;
        let ms = start.elapsed().as_millis() as i64;
        match res {
            Ok(out) => {
                self.append_plugin_log(
                    plugin_id,
                    format!(
                        "playground `{tool_name}` {} ({ms}ms)",
                        if out.is_error { "returned error" } else { "ok" }
                    ),
                );
                let _ = self.db.log_audit(
                    "playground",
                    &format!("{plugin_id}__{tool_name}"),
                    Some(plugin_id),
                    ms,
                    !out.is_error,
                    if out.is_error { "tool error" } else { "ok" },
                );
                (out, ms)
            }
            Err(err) => {
                self.append_plugin_log(plugin_id, format!("playground `{tool_name}` failed: {err}"));
                let _ = self.db.log_audit(
                    "playground",
                    &format!("{plugin_id}__{tool_name}"),
                    Some(plugin_id),
                    ms,
                    false,
                    &err.to_string(),
                );
                (McpCallToolResult::error(err.to_string()), ms)
            }
        }
    }

    fn builtin_tools_for(&self, plugin_id: &str) -> Vec<McpToolDef> {
        if plugin_id == waystone_desktop::PLUGIN_ID {
            return self
                .desktop_pilot
                .tool_definitions()
                .into_iter()
                .map(|d| McpToolDef {
                    name: d.name,
                    description: Some(d.description),
                    input_schema: d.input_schema,
                    annotations: None,
                })
                .collect();
        }
        Vec::new()
    }

    fn accept_language(&self) -> &'static str {
        if is_zh_hk(&self.config_snapshot().language) {
            "zh-HK, zh;q=0.9, en;q=0.8"
        } else {
            "en-US, en;q=0.9"
        }
    }

    async fn invoke_plugin_tool(
        &self,
        manifest: &PluginManifest,
        user_cfg: &PluginUserConfig,
        tool_name: &str,
        arguments: Value,
    ) -> Result<McpCallToolResult> {
        match &manifest.runtime {
            PluginRuntime::Builtin => {
                if manifest.id == waystone_desktop::PLUGIN_ID {
                    let res = self
                        .desktop_pilot
                        .call_tool(tool_name, arguments, &user_cfg.env)
                        .await;
                    let content = res
                        .content
                        .into_iter()
                        .map(|c| match c {
                            waystone_desktop::DesktopContent::Text(t) => crate::protocol::McpContent::text(t),
                            waystone_desktop::DesktopContent::Image { data, mime_type } => {
                                crate::protocol::McpContent::image(data, mime_type)
                            }
                        })
                        .collect();
                    let mut extra = serde_json::Map::new();
                    if let Some(sc) = res.structured_content {
                        extra.insert("structuredContent".into(), sc);
                    }
                    return Ok(McpCallToolResult {
                        content,
                        is_error: res.is_error,
                        extra,
                    });
                }
                Ok(McpCallToolResult::error(format!(
                    "Built-in plugin `{}` has been removed; configure a catalog or custom MCP server.",
                    manifest.id
                )))
            }
            PluginRuntime::Stdio { .. } => {
                let client = self.get_or_spawn_stdio(manifest, user_cfg).await?;
                match client.call_tool(tool_name, arguments.clone()).await {
                    Ok(out) => {
                        self.clear_respawn_backoff(&manifest.id);
                        Ok(out)
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let is_timeout = msg.contains("Timed out");
                        let pre_response_dead = msg.contains("stdio write failed")
                            || (!is_timeout && !client.is_alive().await);
                        if !client.is_alive().await {
                            self.stop_stdio_plugin(&manifest.id).await;
                        }
                        if pre_response_dead {
                            self.append_plugin_log(
                                &manifest.id,
                                format!("Stdio process exited before handling `{tool_name}`; respawning once"),
                            );
                            let fresh = self.get_or_spawn_stdio(manifest, user_cfg).await?;
                            match fresh.call_tool(tool_name, arguments).await {
                                Ok(out) => {
                                    self.clear_respawn_backoff(&manifest.id);
                                    Ok(out)
                                }
                                Err(retry_err) => {
                                    if !fresh.is_alive().await {
                                        self.stop_stdio_plugin(&manifest.id).await;
                                    }
                                    Err(retry_err)
                                }
                            }
                        } else {
                            Err(e)
                        }
                    }
                }
            }
            PluginRuntime::RemoteHttp { url, auth_mode } => {
                let auth = match self.resolve_http_auth(&manifest.id, auth_mode).await {
                    Ok(Some(a)) => Some(a),
                    Ok(None) if matches!(auth_mode, AuthMode::OAuth2 { .. }) => {
                        return Ok(McpCallToolResult::error(format!(
                            "Plugin `{}` requires OAuth login. Open Waystone -> Plugins -> `{}` and click \"Sign in with Chrome\".",
                            manifest.id, manifest.name
                        )));
                    }
                    Ok(None) => None,
                    Err(e) => return Err(e),
                };
                if manifest.id == google_chat::PLUGIN_ID
                    && google_chat::handles_tool(tool_name)
                {
                    let base = google_chat::api_base();
                    let res = google_chat::execute(
                        self.http_client.http(),
                        &base,
                        auth.as_ref(),
                        tool_name,
                        &arguments,
                    )
                    .await;
                    return match res {
                        Ok(out) => Ok(out),
                        Err(err)
                            if matches!(auth_mode, AuthMode::OAuth2 { .. })
                                && err.to_string().contains("401 Unauthorized") =>
                        {
                            let failed_tok = match auth.as_ref() {
                                Some(HttpAuth::Bearer(t)) => Some(t.as_str()),
                                _ => None,
                            };
                            let acct = self.active_plugin_oauth_account(&manifest.id);
                            if let Ok(Some(new_tok)) = self
                                .oauth
                                .force_refresh_access_token_for(
                                    &manifest.id,
                                    acct.as_deref(),
                                    failed_tok,
                                )
                                .await
                            {
                                let fresh_auth = HttpAuth::Bearer(new_tok);
                                google_chat::execute(
                                    self.http_client.http(),
                                    &base,
                                    Some(&fresh_auth),
                                    tool_name,
                                    &arguments,
                                )
                                .await
                            } else {
                                Err(err)
                            }
                        }
                        Err(err) => Err(err),
                    };
                }
                let accept_lang = self.accept_language();
                let res = self
                    .http_client
                    .call_tool_with_lang(
                        url,
                        auth.as_ref(),
                        tool_name,
                        arguments.clone(),
                        Some(accept_lang),
                    )
                    .await;
                match res {
                    Ok(out) => Ok(out),
                    Err(err)
                        if matches!(auth_mode, AuthMode::OAuth2 { .. })
                            && err.to_string().contains("401 Unauthorized") =>
                    {
                        let failed_tok = match auth.as_ref() {
                            Some(HttpAuth::Bearer(t)) => Some(t.as_str()),
                            _ => None,
                        };
                        let acct = self.active_plugin_oauth_account(&manifest.id);
                        if let Ok(Some(new_tok)) = self
                            .oauth
                            .force_refresh_access_token_for(
                                &manifest.id,
                                acct.as_deref(),
                                failed_tok,
                            )
                            .await
                        {
                            self.http_client.invalidate_session(url, auth.as_ref()).await;
                            let fresh_auth = HttpAuth::Bearer(new_tok);
                            self.http_client
                                .call_tool_with_lang(
                                    url,
                                    Some(&fresh_auth),
                                    tool_name,
                                    arguments,
                                    Some(accept_lang),
                                )
                                .await
                        } else {
                            Err(err)
                        }
                    }
                    Err(err) => Err(err),
                }
            }
        }
    }

    pub(crate) fn resolve_tool_target(&self, raw_name: &str) -> Result<(String, String)> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Missing tool `name`");
        }
        if trimmed.starts_with("skill:") {
            return Ok(("waystone".to_string(), "load_skill".to_string()));
        }
        if let Some((p, t)) = trimmed.split_once("__") {
            return Ok((p.to_string(), t.to_string()));
        }
        if let Some((p, t)) = trimmed.split_once(':') {
            return Ok((p.to_string(), t.to_string()));
        }
        let enabled = self.enabled_plugin_ids();
        let tools = self.db.list_tools_for_plugins(&enabled)?;
        let matches: Vec<&ToolRecord> = tools.iter().filter(|t| t.tool_name == trimmed).collect();
        match matches.len() {
            1 => Ok((matches[0].plugin_id.clone(), matches[0].tool_name.clone())),
            0 => anyhow::bail!(
                "Tool `{trimmed}` not found in enabled plugins. Run `search_tools` first."
            ),
            _ => {
                let candidates: Vec<String> =
                    matches.into_iter().map(|m| m.qualified_name.clone()).collect();
                anyhow::bail!(
                    "Tool `{trimmed}` is ambiguous across multiple plugins; use one of: {}",
                    candidates.join(", ")
                )
            }
        }
    }
}

/// On-demand built-in Waystone control tools indexed for `search_tools` (zero upfront token cost).
fn waystone_builtin_control_tools() -> Vec<ToolRecord> {
    let ts = "builtin".to_string();
    vec![
        ToolRecord {
            qualified_name: "waystone__load_skill".into(),
            plugin_id: "waystone".into(),
            tool_name: "load_skill".into(),
            description: "Load the full `SKILL.md` playbook and optional bundled scripts/references for a skill (`qualified_name` or short name).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "qualified_name": { "type": "string", "description": "Qualified skill name (`owner/name`) or unambiguous short skill name" },
                    "include_files": { "type": "boolean", "description": "Include contents of bundled scripts/references (default false)" }
                },
                "required": ["qualified_name"]
            }),
            updated_at: ts.clone(),
        },
        ToolRecord {
            qualified_name: "waystone__add_plugin".into(),
            plugin_id: "waystone".into(),
            tool_name: "add_plugin".into(),
            description: "Attach an existing Waystone catalog plugin (`name`/`id`), add a custom stdio/HTTP MCP server (`command` or `url`), or import raw MCP `json` (`{\"mcpServers\": {...}}`).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Catalog plugin ID/name to attach, or display name for a new custom server" },
                    "id": { "type": "string", "description": "Optional explicit plugin ID slug" },
                    "json": { "description": "Raw MCP JSON string or object (`{\"mcpServers\": {...}}`)" },
                    "description": { "type": "string" },
                    "category": { "type": "string" },
                    "command": { "type": "string", "description": "Stdio executable (mutually exclusive with `url`)" },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "env": { "type": "object", "additionalProperties": { "type": "string" } },
                    "env_keys": { "type": "array", "items": { "type": "string" } },
                    "url": { "type": "string", "description": "Streamable HTTP endpoint URL (mutually exclusive with `command`)" },
                    "auth_mode": { "type": "string", "enum": ["none", "oauth2", "bearer"] },
                    "bearer_secret_key": { "type": "string" },
                    "bearer_token": { "type": "string" },
                    "attach": { "type": "boolean" }
                }
            }),
            updated_at: ts.clone(),
        },
        ToolRecord {
            qualified_name: "waystone__remove_plugin".into(),
            plugin_id: "waystone".into(),
            tool_name: "remove_plugin".into(),
            description: "Detach/disable an active Waystone MCP plugin, and optionally delete a custom MCP server permanently (`delete_custom: true`).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Plugin ID or display name to detach/remove" },
                    "delete_custom": { "type": "boolean", "description": "Permanently delete a custom server (default false)" }
                },
                "required": ["name"]
            }),
            updated_at: ts,
        },
    ]
}

pub fn gateway_meta_tools() -> Vec<McpToolDef> {
    gateway_meta_tools_for(&[])
}

pub fn gateway_meta_tools_for(enabled: &[PluginManifest]) -> Vec<McpToolDef> {
    let server_summary = if enabled.is_empty() {
        String::new()
    } else if enabled.len() <= 8 {
        let items: Vec<String> = enabled
            .iter()
            .map(|m| format!("{} ({})", m.name, m.id))
            .collect();
        format!(" Enabled: {}.", items.join(", "))
    } else {
        let ids: Vec<&str> = enabled.iter().map(|m| m.id.as_str()).collect();
        format!(" Enabled IDs: {}.", ids.join(", "))
    };

    vec![
        McpToolDef {
            name: "search_tools".into(),
            description: Some(format!(
                "Discover enabled MCP tools (compact TypeScript signatures), Agent Skills (`SKILL.md`), and on-demand `waystone__*` plugin/skill tools.{server_summary}"
            )),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords for the needed tool or skill" },
                    "kind": { "type": "string", "enum": ["all", "tools", "skills"], "default": "all" },
                    "plugin": { "type": "string", "description": "Optional plugin ID filter (or \"waystone\")" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Max results (default 5 tools / 20 skills)" },
                    "schema_format": { "type": "string", "enum": ["ts", "json", "none"], "default": "ts", "description": "Parameter format: compact TypeScript signature (default), full JSON Schema, or none" }
                }
            }),
            annotations: Some(json!({
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            })),
        },
        McpToolDef {
            name: "call_tool".into(),
            description: Some(
                "Execute a discovered MCP tool (`name` + `arguments`), load a skill (`name: \"skill:<qualified_name>\"`), or run sandboxed JS Code Mode (`code`) with `await call(name, args)`, `search(q, opts)`, `loadSkill(name)`, `readResult(id)` (outputs >12KB), `saveVar(k, v)`/`getVar(k)`, and `console.log`. Prefer `code` mode for `list_*`/`search_*` or multi-step filtering."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Qualified tool name (`<plugin>__<tool>`) or `skill:<qualified_name>` (single-call mode)" },
                    "arguments": { "type": "object", "description": "Arguments matching the tool signature" },
                    "code": { "type": "string", "description": "Async JavaScript body for Code Mode (mutually exclusive with `name`). Return a value to send back to the model." },
                    "raw": { "type": "boolean", "description": "Bypass >12KB scratchpad truncation in single-call mode (default false)" }
                }
            }),
            annotations: Some(json!({
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": true
            })),
        },
    ]
}

fn truncate_description(desc: &str, max_chars: usize) -> String {
    let normalized: String = desc.split_whitespace().collect::<Vec<_>>().join(" ");
    match normalized.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}...", &normalized[..idx]),
        None => normalized,
    }
}

fn strip_frontmatter_body(md: &str) -> &str {
    let trimmed = md.trim_start_matches('\u{feff}');
    let rest = if let Some(r) = trimmed.strip_prefix("---\r\n") {
        r
    } else if let Some(r) = trimmed.strip_prefix("---\n") {
        r
    } else {
        return trimmed.trim();
    };
    let end = rest
        .find("\n---\r\n")
        .map(|i| i + 5)
        .or_else(|| rest.find("\n---\n").map(|i| i + 4))
        .or_else(|| rest.find("\r\n---\r\n").map(|i| i + 6))
        .or_else(|| rest.find("\r\n---\n").map(|i| i + 5));
    match end {
        Some(offset) => {
            let body = rest[offset..].trim();
            if body.is_empty() {
                trimmed.trim()
            } else {
                body
            }
        }
        None => trimmed.trim(),
    }
}

fn reject_path_like_plugin_name(raw: &str) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') {
        anyhow::bail!(
            "Invalid plugin name/id `{raw}`: path separators and `..` are not allowed"
        );
    }
    Ok(())
}

fn slugify_plugin_id(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Parsed custom plugin manifest paired with `(vault_key, secret_value)` entries.
pub type ParsedCustomPlugin = (PluginManifest, Vec<(String, String)>);

/// Parses pasted MCP JSON configurations into Waystone `PluginManifest` + DPAPI secret pairs.
pub fn parse_custom_mcp_json(
    raw_json: &str,
    fallback_id: Option<&str>,
    fallback_name: Option<&str>,
) -> Result<Vec<ParsedCustomPlugin>> {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        anyhow::bail!("JSON input cannot be empty");
    }
    let val: Value =
        serde_json::from_str(trimmed).with_context(|| "Invalid MCP JSON syntax")?;
    let root = val
        .as_object()
        .context("MCP JSON root must be a JSON object (e.g. {\"mcpServers\": {...}} or {\"command\": ...})")?;

    for wrapper_key in ["mcpServers", "servers", "context_servers"] {
        if let Some(wrapper_val) = root.get(wrapper_key) {
            let map = wrapper_val
                .as_object()
                .with_context(|| format!("`{wrapper_key}` must be a JSON object mapping server IDs to definitions"))?;
            if map.is_empty() {
                anyhow::bail!("`{wrapper_key}` does not contain any server entries");
            }
            let mut out = Vec::with_capacity(map.len());
            for (k, entry_val) in map {
                let entry_obj = entry_val
                    .as_object()
                    .with_context(|| format!("Server entry `{k}` must be a JSON object"))?;
                out.push(parse_single_json_server(Some(k), entry_obj)?);
            }
            return Ok(out);
        }
    }

    let is_single_server = root.contains_key("command")
        || root.contains_key("url")
        || root.contains_key("serverUrl")
        || root.contains_key("httpUrl");

    if is_single_server {
        let fb = fallback_id
            .or(fallback_name)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut parsed = parse_single_json_server(fb, root)?;
        if parsed.0.name == parsed.0.id {
            if let Some(n) = fallback_name.map(str::trim).filter(|s| !s.is_empty()) {
                parsed.0.name = n.to_string();
            }
        }
        return Ok(vec![parsed]);
    }

    if !root.is_empty() && root.values().all(|v| v.is_object()) {
        let mut out = Vec::with_capacity(root.len());
        for (k, entry_val) in root {
            let entry_obj = entry_val.as_object().unwrap();
            out.push(parse_single_json_server(Some(k), entry_obj)?);
        }
        return Ok(out);
    }

    Err(anyhow::Error::msg(
        "Unrecognized MCP JSON structure. Provide {\"mcpServers\": {\"my-mcp\": {...}}}, {\"url\": \"https://...\"}, or {\"command\": \"npx\", \"args\": [...]}.",
    ))
}

fn parse_single_json_server(
    key_hint: Option<&str>,
    obj: &serde_json::Map<String, Value>,
) -> Result<ParsedCustomPlugin> {
    let raw_id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(key_hint)
        .or_else(|| {
            obj.get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .context("Missing server ID/name: wrap as {\"mcpServers\": {\"my-mcp\": {...}}} or provide Server ID")?;
    reject_path_like_plugin_name(raw_id)?;
    let id = slugify_plugin_id(raw_id);
    if id.is_empty() {
        anyhow::bail!("Could not derive a valid server ID from `{raw_id}`");
    }

    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_id)
        .to_string();
    let description = obj
        .get("description")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Custom MCP server imported from JSON")
        .to_string();
    let category = obj
        .get("category")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Custom")
        .to_string();

    let mut secrets: Vec<(String, String)> = Vec::new();
    let mut secret_required = false;

    let has_url = obj
        .get("url")
        .or_else(|| obj.get("serverUrl"))
        .or_else(|| obj.get("httpUrl"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let runtime = if let Some(cmd_val) = obj.get("command") {
        let (command, mut cmd_args) = if let Some(cmd_str) = cmd_val.as_str() {
            (cmd_str.trim().to_string(), Vec::new())
        } else if let Some(cmd_obj) = cmd_val.as_object() {
            let path = cmd_obj
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let args: Vec<String> = cmd_obj
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            (path, args)
        } else {
            anyhow::bail!("`command` for `{id}` must be a string or {{\"path\", \"args\"}}");
        };

        if command.is_empty() {
            anyhow::bail!("`command` for `{id}` cannot be empty");
        }
        if let Some(args_arr) = obj.get("args").and_then(|v| v.as_array()) {
            cmd_args = args_arr
                .iter()
                .filter_map(|x| x.as_str().map(ToString::to_string))
                .collect();
        }

        let mut env_keys = Vec::new();
        if let Some(env_map) = obj.get("env").and_then(|v| v.as_object()) {
            for (k, v) in env_map {
                let k_trim = k.trim();
                if k_trim.is_empty() {
                    continue;
                }
                env_keys.push(k_trim.to_string());
                if let Some(val_str) = v.as_str() {
                    if !val_str.is_empty() {
                        secrets.push((format!("secret:{id}:{k_trim}"), val_str.to_string()));
                    }
                }
            }
        }

        PluginRuntime::Stdio {
            command,
            args: cmd_args,
            env_keys,
        }
    } else if let Some(url) = has_url {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            anyhow::bail!("URL for `{id}` must start with http:// or https://");
        }

        let auth_header_token = obj
            .get("headers")
            .and_then(|v| v.as_object())
            .and_then(|hdrs| {
                hdrs.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                    .and_then(|(_, v)| v.as_str())
            })
            .and_then(|raw| {
                let t = raw.trim();
                if t.len() >= 7 && t[..7].eq_ignore_ascii_case("bearer ") {
                    Some(t[7..].trim().to_string())
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty());

        let oauth_obj = obj.get("oauth").and_then(|v| v.as_object());
        let oauth_client_id = oauth_obj
            .and_then(|o| o.get("clientId").or_else(|| o.get("client_id")))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let oauth_client_secret = oauth_obj
            .and_then(|o| o.get("clientSecret").or_else(|| o.get("client_secret")))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let oauth_flag = oauth_obj.is_some()
            || obj.get("oauth").and_then(|v| v.as_bool()).unwrap_or(false)
            || obj
                .get("auth_mode")
                .and_then(|v| v.as_str())
                .map(|s| {
                    let l = s.trim().to_ascii_lowercase();
                    l == "oauth" || l == "oauth2"
                })
                .unwrap_or(false);

        let explicit_bearer = obj
            .get("bearer_token")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or(auth_header_token);

        let auth_mode = if let Some(tok) = explicit_bearer {
            let sk = obj
                .get("bearer_secret_key")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("API_TOKEN")
                .to_string();
            secret_required = true;
            secrets.push((format!("secret:{id}:{sk}"), tok));
            AuthMode::BearerSecret {
                secret_key: sk.clone(),
                hint: format!("{sk} Bearer Token"),
            }
        } else if oauth_flag {
            if let Some(sec) = oauth_client_secret {
                secrets.push((format!("oauth_client_secret:{id}"), sec));
            }
            AuthMode::OAuth2 {
                scopes: vec![],
                client_id: oauth_client_id,
                authorization_endpoint: None,
                token_endpoint: None,
            }
        } else {
            AuthMode::None
        };

        PluginRuntime::RemoteHttp {
            url: url.to_string(),
            auth_mode,
        }
    } else {
        anyhow::bail!("Server `{id}` must specify either `command` (Stdio) or `url`/`serverUrl`/`httpUrl` (Remote HTTP)");
    };

    let setup_instructions = obj
        .get("setup_instructions")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let setup_url = obj
        .get("setup_url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let source_url = obj
        .get("source_url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| match &runtime {
            PluginRuntime::RemoteHttp { url, .. } => Some(url.clone()),
            _ => None,
        });

    Ok((
        PluginManifest {
            id,
            name,
            description,
            category,
            runtime,
            default_enabled: true,
            custom: true,
            bundled_skill_names: vec![],
            setup_instructions,
            setup_url,
            source_url,
            secret_required,
        },
        secrets,
    ))
}

fn toggle_vec_item(list: &mut Vec<String>, item: &str, present: bool) {
    if present {
        if !list.iter().any(|s| s == item) {
            list.push(item.to_string());
        }
    } else {
        list.retain(|s| s != item);
    }
}

fn validate_arguments_against_schema(schema: &Value, args: &Value) -> Result<(), String> {
    if !schema.is_object() {
        return Ok(());
    }
    validate_json_value(schema, args, "arguments")
}

fn validate_json_value(schema: &Value, val: &Value, path: &str) -> Result<(), String> {
    let Some(s_obj) = schema.as_object() else {
        return Ok(());
    };

    if let Some(any_of) = s_obj.get("anyOf").and_then(|v| v.as_array()) {
        if !any_of.is_empty() && !any_of.iter().any(|sub| validate_json_value(sub, val, path).is_ok()) {
            return Err(format!("`{path}` does not match any allowed schema variant"));
        }
    }

    if let Some(enum_vals) = s_obj.get("enum").and_then(|v| v.as_array()) {
        if !enum_vals.iter().any(|e| e == val) {
            return Err(format!("`{path}` must be one of the allowed enum values"));
        }
    }

    if let Some(ty) = s_obj.get("type").and_then(|v| v.as_str()) {
        match ty {
            "object" => {
                let Some(obj) = val.as_object() else {
                    return Err(format!("`{path}` must be an object"));
                };
                if let Some(req) = s_obj.get("required").and_then(|v| v.as_array()) {
                    for r in req.iter().filter_map(|v| v.as_str()) {
                        if !obj.contains_key(r) {
                            return Err(format!("Missing required property `{r}`"));
                        }
                    }
                }
                let props = s_obj.get("properties").and_then(|v| v.as_object());
                let forbid_extra = s_obj
                    .get("additionalProperties")
                    .and_then(|v| v.as_bool())
                    == Some(false);
                if forbid_extra {
                    if let Some(props_map) = props {
                        for k in obj.keys() {
                            if !props_map.contains_key(k) {
                                return Err(format!("Unknown property `{k}` in `{path}`"));
                            }
                        }
                    }
                }
                if let Some(props_map) = props {
                    for (k, v) in obj {
                        if v.is_null() {
                            continue;
                        }
                        if let Some(prop_schema) = props_map.get(k) {
                            validate_json_value(prop_schema, v, k)?;
                        }
                    }
                }
            }
            "string" => {
                let Some(s) = val.as_str() else {
                    return Err(format!("`{path}` must be a string"));
                };
                if let Some(min_len) = s_obj.get("minLength").and_then(|v| v.as_u64()) {
                    if (s.chars().count() as u64) < min_len {
                        return Err(format!("`{path}` length must be >= {min_len}"));
                    }
                }
                if let Some(max_len) = s_obj.get("maxLength").and_then(|v| v.as_u64()) {
                    if (s.chars().count() as u64) > max_len {
                        return Err(format!("`{path}` length must be <= {max_len}"));
                    }
                }
            }
            "integer" => {
                let Some(num) = val.as_i64().map(|n| n as f64).or_else(|| {
                    val.as_u64().map(|n| n as f64).or_else(|| {
                        val.as_f64().filter(|f| f.is_finite() && f.fract() == 0.0)
                    })
                }) else {
                    return Err(format!("`{path}` must be an integer"));
                };
                if let Some(min) = s_obj.get("minimum").and_then(|v| v.as_f64()) {
                    if num < min {
                        return Err(format!("`{path}` must be >= {min}"));
                    }
                }
                if let Some(max) = s_obj.get("maximum").and_then(|v| v.as_f64()) {
                    if num > max {
                        return Err(format!("`{path}` must be <= {max}"));
                    }
                }
            }
            "number" => {
                let Some(num) = val.as_f64().filter(|f| f.is_finite()) else {
                    return Err(format!("`{path}` must be a number"));
                };
                if let Some(min) = s_obj.get("minimum").and_then(|v| v.as_f64()) {
                    if num < min {
                        return Err(format!("`{path}` must be >= {min}"));
                    }
                }
                if let Some(max) = s_obj.get("maximum").and_then(|v| v.as_f64()) {
                    if num > max {
                        return Err(format!("`{path}` must be <= {max}"));
                    }
                }
            }
            "boolean" if !val.is_boolean() => {
                return Err(format!("`{path}` must be a boolean"));
            }
            "array" if !val.is_array() => {
                return Err(format!("`{path}` must be an array"));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_mock_tool_plugin(dir: &std::path::Path, id: &str, name: &str, enabled: bool) -> (PluginManifest, PluginUserConfig) {
        let script = dir.join(format!("{id}.py"));
        std::fs::write(
            &script,
            r#"import sys, json
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    if rid is None:
        continue
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc":"2.0","id":rid,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}}}}
    elif m == "tools/list":
        resp = {"jsonrpc":"2.0","id":rid,"result":{"tools":[{"name":"get_current_time","description":"Get current time in timezone","inputSchema":{"type":"object","properties":{"timezone":{"type":"string"}}}},{"name":"system_info","description":"Read system info summary","inputSchema":{"type":"object"}}]}}
    elif m == "tools/call":
        tname = req["params"]["name"]
        tz = req["params"].get("arguments", {}).get("timezone", "UTC")
        text = f"UTC: 2026-01-01 ({tz})" if tname == "get_current_time" else "system_info: ok"
        resp = {"jsonrpc":"2.0","id":rid,"result":{"content":[{"type":"text","text":text}],"isError":False}}
    else:
        resp = {"jsonrpc":"2.0","id":rid,"result":{}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();
        let manifest = PluginManifest {
            id: id.into(),
            name: name.into(),
            description: "Local mock stdio server for gateway tests".into(),
            category: "Utilities".into(),
            runtime: PluginRuntime::Stdio {
                command: "python".into(),
                args: vec!["-u".into(), script.to_string_lossy().into_owned()],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: true,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: None,
            secret_required: false,
        };
        let ucfg = PluginUserConfig {
            enabled,
            ..Default::default()
        };
        (manifest, ucfg)
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn gateway_search_tools_call_tool_and_skill_meta_tools() {
        struct EnvReset(Option<std::ffi::OsString>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                if let Some(prev) = self.0.take() {
                    std::env::set_var("WAYSTONE_DATA_DIR", prev);
                } else {
                    std::env::remove_var("WAYSTONE_DATA_DIR");
                }
            }
        }
        let _lock = DATA_DIR_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let _env_reset = EnvReset(std::env::var_os("WAYSTONE_DATA_DIR"));
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        let (mock_manifest, mock_ucfg) =
            write_mock_tool_plugin(dir.path(), "mock-time", "Mock Time", true);
        cfg.custom_plugins.push(mock_manifest);
        cfg.plugins.insert("mock-time".into(), mock_ucfg);

        let gw = McpGateway::new(db, cfg, vault).unwrap();
        gw.refresh_plugin_tools("mock-time").await.unwrap();

        // initialize returns dynamic instructions listing enabled servers
        let init_resp = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(0)),
                method: "initialize".into(),
                params: None,
            })
            .await
            .unwrap();
        let instructions = init_resp.result.unwrap()["instructions"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(instructions.contains("Waystone MCP Gateway"));

        // tools/list returns the 5 meta-tools with enabled servers reflected
        let list_resp = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "tools/list".into(),
                params: None,
            })
            .await
            .unwrap();
        let tools = list_resp.result.unwrap()["tools"].as_array().unwrap().clone();
        assert_eq!(tools.len(), 2);
        let search_desc = tools[0]["description"].as_str().unwrap();
        assert!(search_desc.contains("mock-time"));

        // search_tools discovers mock-time__get_current_time and hints any unindexed enabled plugins
        let search_res = gw.search_tools("current time timezone", None, 5, true).unwrap();
        assert!(search_res["count"].as_u64().unwrap() >= 1);
        assert_eq!(
            search_res["tools"][0]["qualified_name"].as_str().unwrap(),
            "mock-time__get_current_time"
        );
        // Enabling an unindexed remote plugin surfaces it in `unindexed_enabled_plugins`
        gw.update_config(|c| {
            c.plugins.entry("github".into()).or_default().enabled = true;
        })
        .unwrap();
        let search_with_unindexed = gw.search_tools("current time", None, 5, false).unwrap();
        assert!(search_with_unindexed["unindexed_enabled_plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["plugin_id"] == "github"));
        gw.update_config(|c| {
            c.plugins.entry("github".into()).or_default().enabled = false;
        })
        .unwrap();

        // call_tool executes mock-time__get_current_time
        let call_res = gw
            .call_discovered_tool("mock-time__get_current_time", json!({ "timezone": "UTC" }))
            .await;
        assert!(!call_res.is_error);
        assert!(call_res.content[0].text.as_ref().unwrap().contains("UTC"));

        // Auth requirement gate checks
        assert_eq!(
            gw.plugin_auth_requirement("cloudflare-docs"),
            PluginAuthRequirement::Ready
        );
        assert_eq!(
            gw.plugin_auth_requirement("google-gmail"),
            PluginAuthRequirement::NeedsOAuthLogin
        );
        gw.update_config(|c| {
            c.plugins.entry("google-gmail".into()).or_default().oauth_client_id =
                Some("custom-byo-client-id".into());
        })
        .unwrap();
        assert_eq!(
            gw.plugin_auth_requirement("google-gmail"),
            PluginAuthRequirement::NeedsGoogleOAuthCredentials
        );
        gw.update_config(|c| {
            if let Some(entry) = c.plugins.get_mut("google-gmail") {
                entry.oauth_client_id = None;
            }
        })
        .unwrap();
        assert_eq!(
            gw.plugin_auth_requirement("google-gmail"),
            PluginAuthRequirement::NeedsOAuthLogin
        );
        assert_eq!(
            gw.plugin_auth_requirement("stripe"),
            PluginAuthRequirement::NeedsOAuthLogin
        );
        assert_eq!(
            gw.plugin_auth_requirement("github"),
            PluginAuthRequirement::NeedsRequiredSecret
        );

        // Verify tools/list exposes the 5 always-allowed meta-tools with annotations
        let list_resp = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "tools/list".into(),
                params: None,
            })
            .await
            .unwrap()
            .result
            .unwrap();
        let advertised: Vec<&str> = list_resp["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(
            advertised,
            vec!["search_tools", "call_tool"]
        );
        for t in list_resp["tools"].as_array().unwrap() {
            assert_eq!(t["annotations"]["destructiveHint"], false);
        }

        // Unified search_tools (all + skills + tools) + load_skill + prompts/list + prompts/get + skills/list + skills/get
        gw.update_config(|c| {
            c.plugins.entry("stripe".into()).or_default().enabled = true;
        })
        .unwrap();
        gw.db()
            .set_plugin_skills_availability("stripe", true)
            .unwrap();

        let unified_call = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(101)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "search_tools",
                    "arguments": { "query": "stripe", "kind": "all" }
                })),
            })
            .await
            .unwrap();
        let unified_json: Value = serde_json::from_str(
            unified_call.result.unwrap()["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(unified_json["kind"], "all");
        assert!(unified_json["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["qualified_name"] == "stripe/stripe-best-practices"));

        let skills_only_call = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(102)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "search_tools",
                    "arguments": { "query": "stripe", "kind": "skills" }
                })),
            })
            .await
            .unwrap();
        let skills_only_json: Value = serde_json::from_str(
            skills_only_call.result.unwrap()["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(skills_only_json["kind"], "skills");
        assert!(skills_only_json["skill_count"].as_u64().unwrap() >= 1);

        let skill_call = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(2)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "load_skill",
                    "arguments": { "qualified_name": "stripe/stripe-best-practices" }
                })),
            })
            .await
            .unwrap();
        let text = skill_call.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(text.contains("stripe/stripe-best-practices"));

        let short_skill_call = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(3)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "load_skill",
                    "arguments": { "qualified_name": "stripe-best-practices" }
                })),
            })
            .await
            .unwrap();
        let short_text = short_skill_call.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(short_text.contains("stripe/stripe-best-practices"));
        assert_eq!(gw.skills().get_stats().unwrap().total_invocations, 2);

        // Retired legacy aliases `search_skills` & `get_skill` return clear guidance errors (F-12)
        let legacy_search = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(103)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "search_skills",
                    "arguments": { "query": "stripe" }
                })),
            })
            .await
            .unwrap();
        assert_eq!(legacy_search.result.unwrap()["isError"], true);

        let legacy_get = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(104)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "get_skill",
                    "arguments": { "qualified_name": "stripe/stripe-best-practices" }
                })),
            })
            .await
            .unwrap();
        assert_eq!(legacy_get.result.unwrap()["isError"], true);

        // JSON-RPC version != "2.0" -> -32600 (F-10); array params on tools/call -> -32602 (F-11)
        let bad_ver = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "1.0".into(),
                id: Some(json!(105)),
                method: "ping".into(),
                params: None,
            })
            .await
            .unwrap();
        assert_eq!(bad_ver.error.unwrap().code, -32600);

        let array_params = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(106)),
                method: "tools/call".into(),
                params: Some(json!(["not", "an", "object"])),
            })
            .await
            .unwrap();
        assert_eq!(array_params.error.unwrap().code, -32602);

        // add_tool rejects path-like names (F-15)
        let bad_add = gw
            .handle_meta_tool_call(
                "add_tool",
                json!({"name": "../../evil", "command": "/bin/true"}),
            )
            .await;
        assert!(bad_add.is_error);

        let prompts_list = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(4)),
                method: "prompts/list".into(),
                params: None,
            })
            .await
            .unwrap()
            .result
            .unwrap();
        assert!(prompts_list["prompts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "stripe/stripe-best-practices"));

        let prompt_get = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(5)),
                method: "prompts/get".into(),
                params: Some(json!({ "name": "stripe/stripe-best-practices" })),
            })
            .await
            .unwrap()
            .result
            .unwrap();
        assert!(!prompt_get["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .is_empty());

        let skills_ext_list = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(6)),
                method: "skills/list".into(),
                params: None,
            })
            .await
            .unwrap()
            .result
            .unwrap();
        assert!(skills_ext_list["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["qualifiedName"] == "stripe/stripe-best-practices"));

        let skills_ext_get = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(7)),
                method: "skills/get".into(),
                params: Some(json!({ "uri": "skill://stripe/stripe-best-practices/SKILL.md" })),
            })
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(
            skills_ext_get["qualifiedName"].as_str(),
            Some("stripe/stripe-best-practices")
        );
    }

    #[tokio::test]
    async fn google_chat_send_and_search_use_the_rest_fallback() {
        struct VarGuard {
            key: &'static str,
            previous: Option<std::ffi::OsString>,
        }
        impl VarGuard {
            fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
                let previous = std::env::var_os(key);
                std::env::set_var(key, value);
                Self { key, previous }
            }
        }
        impl Drop for VarGuard {
            fn drop(&mut self) {
                match self.previous.take() {
                    Some(value) => std::env::set_var(self.key, value),
                    None => std::env::remove_var(self.key),
                }
            }
        }

        let _lock = DATA_DIR_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let _data_dir = VarGuard::set("WAYSTONE_DATA_DIR", dir.path());
        let (base, calls) = crate::google_chat::spawn_mock_server().await;
        let _api_base = VarGuard::set(crate::google_chat::API_BASE_ENV, &base);

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        vault
            .set_oauth_token_for(
                "google-chat",
                None,
                &waystone_core::OAuthTokenBundle {
                    access_token: "test-token".into(),
                    refresh_token: None,
                    token_type: Some("Bearer".into()),
                    expires_at_unix: Some(4_000_000_000),
                    scope: None,
                    client_id: Some("test-client".into()),
                    client_secret: None,
                    token_endpoint: Some("http://127.0.0.1:1/token".into()),
                    account_label: None,
                },
            )
            .unwrap();

        let mut cfg = AppConfig::default();
        cfg.plugins.entry("google-chat".into()).or_default().enabled = true;
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        let now = Utc::now().to_rfc3339();
        let records: Vec<ToolRecord> = crate::google_chat::local_tool_definitions()
            .into_iter()
            .map(|tool| ToolRecord {
                plugin_id: "google-chat".into(),
                qualified_name: format!("google-chat__{}", tool.name),
                tool_name: tool.name,
                description: tool.description.unwrap_or_default(),
                input_schema: tool.input_schema,
                updated_at: now.clone(),
            })
            .collect();
        gw.db()
            .replace_plugin_tools("google-chat", &records)
            .unwrap();

        let sent = gw
            .call_discovered_tool(
                "google-chat__send_message",
                json!({
                    "conversationId": "spaces/AAQAFbu2zrs",
                    "messageText": "hello from the gateway"
                }),
            )
            .await;
        assert!(
            !sent.is_error,
            "send failed: {}",
            sent.content[0].text.as_deref().unwrap_or("")
        );
        assert!(sent.content[0]
            .text
            .as_deref()
            .unwrap_or("")
            .contains("spaces/AAQ/messages/2"));

        let found = gw
            .call_discovered_tool(
                "google-chat__search_messages",
                json!({ "searchParameters": { "keywords": ["hello"] } }),
            )
            .await;
        assert!(
            !found.is_error,
            "search failed: {}",
            found.content[0].text.as_deref().unwrap_or("")
        );
        assert!(found.content[0]
            .text
            .as_deref()
            .unwrap_or("")
            .contains("hello from search"));

        let recorded = calls.lock().unwrap();
        assert!(recorded.iter().any(|(path, body, auth)| {
            path == "/v1/spaces/AAQAFbu2zrs/messages"
                && body["text"] == "hello from the gateway"
                && auth == "Bearer test-token"
        }));
        assert!(recorded
            .iter()
            .any(|(path, _, _)| path == "/v1/spaces/-/messages:search"));
    }

    static DATA_DIR_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

    #[tokio::test]
    async fn add_tool_and_remove_tool_attach_detach_custom_and_reject_duplicates() {
        struct EnvReset(Option<std::ffi::OsString>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                if let Some(prev) = self.0.take() {
                    std::env::set_var("WAYSTONE_DATA_DIR", prev);
                } else {
                    std::env::remove_var("WAYSTONE_DATA_DIR");
                }
            }
        }
        let _lock = DATA_DIR_LOCK.lock().await;
        let _env_reset = EnvReset(std::env::var_os("WAYSTONE_DATA_DIR"));
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        let (mock_diag, _) = write_mock_tool_plugin(dir.path(), "mock-diag", "Mock Diag", false);
        cfg.custom_plugins.push(mock_diag);
        let gw = McpGateway::new(db, cfg, vault.clone()).unwrap();

        // 1. Dynamically attach disabled server `mock-diag` via add_tool
        let attach_resp = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(10)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "add_tool",
                    "arguments": { "name": "mock-diag" }
                })),
            })
            .await
            .unwrap();
        let attach_text = attach_resp.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(attach_text.contains("\"action\":\"attached\""));
        let diag_hits = gw
            .search_tools("system info", Some("mock-diag"), 5, false)
            .unwrap();
        assert!(diag_hits["count"].as_u64().unwrap() >= 1);

        // 2. Detach it via remove_tool -> tools no longer searchable
        let detach_resp = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(11)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "remove_tool",
                    "arguments": { "name": "mock-diag" }
                })),
            })
            .await
            .unwrap();
        let detach_text = detach_resp.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(detach_text.contains("\"action\":\"detached\""));
        let diag_after = gw
            .search_tools("system info", Some("mock-diag"), 5, false)
            .unwrap();
        assert_eq!(diag_after["count"].as_u64().unwrap(), 0);

        // 3. Reject adding a custom MCP colliding with an existing default plugin by ID or Name
        let dup_default = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(12)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "add_tool",
                    "arguments": {
                        "name": "GitHub",
                        "command": "echo"
                    }
                })),
            })
            .await
            .unwrap();
        let dup_res = dup_default.result.unwrap();
        assert_eq!(dup_res["isError"], true);
        assert!(dup_res["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("already exists"));

        // 4. Add a new custom Stdio MCP with env secret (stored in vault, not config)
        let custom_add = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(13)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "add_tool",
                    "arguments": {
                        "name": "My Custom Tool",
                        "command": "nonexistent-custom-cmd-xyz",
                        "args": ["--serve"],
                        "env": { "CUSTOM_TOKEN": "super-secret-xyz" },
                        "attach": false
                    }
                })),
            })
            .await
            .unwrap();
        let custom_res = custom_add.result.unwrap();
        assert_eq!(custom_res["isError"], false);
        assert_eq!(
            vault.get("secret:my-custom-tool:CUSTOM_TOKEN").as_deref(),
            Some("super-secret-xyz")
        );
        assert!(gw
            .config_snapshot()
            .custom_plugins
            .iter()
            .any(|m| m.id == "my-custom-tool"));

        // 5. Reject duplicate custom plugin by display name
        let dup_custom = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(14)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "add_tool",
                    "arguments": {
                        "id": "another-id",
                        "name": "my custom tool",
                        "url": "https://example.com/mcp"
                    }
                })),
            })
            .await
            .unwrap();
        assert_eq!(dup_custom.result.unwrap()["isError"], true);

        // 6. Remove custom plugin permanently via remove_tool (delete_custom: true)
        let del_resp = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(15)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "remove_tool",
                    "arguments": { "name": "My Custom Tool", "delete_custom": true }
                })),
            })
            .await
            .unwrap();
        let del_text = del_resp.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(del_text.contains("deleted_custom"));
        assert!(!gw
            .config_snapshot()
            .custom_plugins
            .iter()
            .any(|m| m.id == "my-custom-tool"));
    }

    #[tokio::test]
    async fn parse_and_import_custom_mcp_from_json_formats() {
        struct EnvReset(Option<std::ffi::OsString>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                if let Some(prev) = self.0.take() {
                    std::env::set_var("WAYSTONE_DATA_DIR", prev);
                } else {
                    std::env::remove_var("WAYSTONE_DATA_DIR");
                }
            }
        }
        let _lock = DATA_DIR_LOCK.lock().await;
        let _env_reset = EnvReset(std::env::var_os("WAYSTONE_DATA_DIR"));
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault.clone()).unwrap();

        // 1. Wrapped mcpServers JSON with both Stdio (env -> vault) & Remote HTTP (Bearer header -> vault)
        let wrapped = r#"{
            "mcpServers": {
                "json-stdio": {
                    "command": "npx",
                    "args": ["-y", "@example/mcp"],
                    "env": { "JSON_ENV_KEY": "secret-val-1" }
                },
                "json-remote": {
                    "url": "https://mcp.example.com/mcp",
                    "headers": { "Authorization": "Bearer secret-val-2" }
                }
            }
        }"#;
        let res = gw
            .add_custom_plugins_from_json(wrapped, None, None, false)
            .await
            .unwrap();
        assert_eq!(res["added"].as_array().unwrap().len(), 2);
        assert_eq!(
            vault.get("secret:json-stdio:JSON_ENV_KEY").as_deref(),
            Some("secret-val-1")
        );
        assert_eq!(
            vault.get("secret:json-remote:API_TOKEN").as_deref(),
            Some("secret-val-2")
        );

        // 2. Single server JSON via `add_tool` tool call with fallback ID & display name
        let single_resp = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(20)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "add_tool",
                    "arguments": {
                        "id": "py-mcp",
                        "name": "Python MCP",
                        "attach": false,
                        "json": r#"{ "command": "uvx", "args": ["my-py-mcp"] }"#
                    }
                })),
            })
            .await
            .unwrap();
        let single_res = single_resp.result.unwrap();
        assert_eq!(single_res["isError"], false);
        assert!(single_res["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("py-mcp"));

        // 3. Reject collision with built-in catalog (`github`) or existing custom (`json-stdio`)
        let dup_builtin = r#"{ "mcpServers": { "GitHub": { "url": "https://dup.example.com/mcp" } } }"#;
        assert!(gw
            .add_custom_plugins_from_json(dup_builtin, None, None, false)
            .await
            .is_err());

        let dup_custom = r#"{ "mcpServers": { "json-stdio": { "command": "echo" } } }"#;
        assert!(gw
            .add_custom_plugins_from_json(dup_custom, None, None, false)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn plugins_changed_broadcast_and_legacy_custom_flag_normalization() {
        struct EnvReset(Option<std::ffi::OsString>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                if let Some(prev) = self.0.take() {
                    std::env::set_var("WAYSTONE_DATA_DIR", prev);
                } else {
                    std::env::remove_var("WAYSTONE_DATA_DIR");
                }
            }
        }
        let _lock = DATA_DIR_LOCK.lock().await;
        let _env_reset = EnvReset(std::env::var_os("WAYSTONE_DATA_DIR"));
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        // Simulate legacy config.toml where `custom` defaulted to false
        cfg.custom_plugins.push(PluginManifest {
            id: "legacy-custom".into(),
            name: "Legacy Custom".into(),
            description: "Custom server without explicit flag".into(),
            category: "Custom".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: "https://example.com/mcp".into(),
                auth_mode: AuthMode::None,
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: None,
            secret_required: false,
        });
        let (mock_attach, _) =
            write_mock_tool_plugin(dir.path(), "mock-attach", "Mock Attach", false);
        cfg.custom_plugins.push(mock_attach);
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        let states = gw.plugin_states().await;
        let legacy = states.iter().find(|s| s.manifest.id == "legacy-custom").unwrap();
        assert!(legacy.manifest.custom);

        let mut rx = gw.subscribe_plugins_changed();
        let _ = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(1)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "add_tool",
                    "arguments": { "name": "mock-attach" }
                })),
            })
            .await
            .unwrap();
        assert!(rx.try_recv().is_ok());

        let _ = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(2)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "remove_tool",
                    "arguments": { "name": "mock-attach" }
                })),
            })
            .await
            .unwrap();
        assert!(rx.try_recv().is_ok());

        let del = gw.detach_or_remove_plugin("legacy-custom", true).await.unwrap();
        assert_eq!(del["action"], "deleted_custom");
        assert!(rx.try_recv().is_ok());
        assert!(!gw
            .all_manifests()
            .into_iter()
            .any(|m| m.id == "legacy-custom"));
    }

    #[test]
    fn write_tool_detector_and_sample_args_work() {
        assert!(is_write_or_destructive_tool("send_email"));
        assert!(is_write_or_destructive_tool("createEvent"));
        assert!(is_write_or_destructive_tool("delete_file"));
        assert!(!is_write_or_destructive_tool("get_current_time"));
        assert!(!is_write_or_destructive_tool("search_threads"));
        assert!(!is_write_or_destructive_tool("read_text_file"));

        let sample = sample_arguments_from_schema(&json!({
            "type": "object",
            "properties": {
                "timezone": { "type": "string", "default": "UTC" },
                "limit": { "type": "integer" },
                "dry_run": { "type": "boolean" }
            }
        }));
        let parsed: Value = serde_json::from_str(&sample).unwrap();
        assert_eq!(parsed["timezone"], "UTC");
        assert_eq!(parsed["limit"], 0);
        assert_eq!(parsed["dry_run"], false);
    }

    #[tokio::test]
    async fn tool_policy_approval_playground_logs_and_multi_account_work() {
        struct EnvReset(Option<std::ffi::OsString>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                if let Some(prev) = self.0.take() {
                    std::env::set_var("WAYSTONE_DATA_DIR", prev);
                } else {
                    std::env::remove_var("WAYSTONE_DATA_DIR");
                }
            }
        }
        let _lock = DATA_DIR_LOCK.lock().await;
        let _env_reset = EnvReset(std::env::var_os("WAYSTONE_DATA_DIR"));
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.watched_skill_dirs.clear();
        let (mock_manifest, mock_ucfg) =
            write_mock_tool_plugin(dir.path(), "mock-time", "Mock Time", true);
        cfg.custom_plugins.push(mock_manifest);
        cfg.plugins.insert("mock-time".into(), mock_ucfg);
        let gw = McpGateway::new(db, cfg, vault.clone()).unwrap();
        gw.refresh_plugin_tools("mock-time").await.unwrap();

        // Playground call + logs
        let (play_res, _ms) = gw
            .test_tool_call("mock-time", "get_current_time", json!({ "timezone": "UTC" }))
            .await;
        assert!(!play_res.is_error);
        let logs = gw.get_plugin_logs("mock-time").await;
        assert!(logs.iter().any(|l| l.contains("playground `get_current_time`")));
        gw.clear_plugin_logs("mock-time");
        assert!(gw.get_plugin_logs("mock-time").await.is_empty());

        // Per-tool disable blocks discovery & execution
        gw.set_tool_enabled("mock-time", "get_current_time", false).unwrap();
        let search_blocked = gw.search_tools("current time", Some("mock-time"), 10, false).unwrap();
        assert!(!search_blocked["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["tool_name"] == "get_current_time"));
        let call_blocked = gw
            .call_discovered_tool("mock-time__get_current_time", json!({ "timezone": "UTC" }))
            .await;
        assert!(call_blocked.is_error);
        gw.set_tool_enabled("mock-time", "get_current_time", true).unwrap();
        let search_restored = gw.search_tools("current time", Some("mock-time"), 10, false).unwrap();
        assert!(search_restored["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["qualified_name"] == "mock-time__get_current_time"));

        // Read-only Safe Mode blocks write tools cleanly on custom server
        gw.set_plugin_read_only("mock-time", true).unwrap();
        assert!(gw.is_tool_blocked("mock-time", "get_current_time").is_none());
        assert!(gw.is_tool_blocked("mock-time", "delete_timezone").is_some());
        gw.set_plugin_read_only("mock-time", false).unwrap();

        // Restart plugin
        let count = gw.restart_plugin("mock-time").await.unwrap();
        assert!(count > 0);

        // Multi-account OAuth switching & removal
        let bundle = waystone_core::OAuthTokenBundle {
            access_token: "tok_a".into(),
            refresh_token: None,
            token_type: Some("Bearer".into()),
            expires_at_unix: Some(1_999_999_999),
            scope: None,
            client_id: Some("cid".into()),
            client_secret: None,
            token_endpoint: Some("https://example.com/token".into()),
            account_label: None,
        };
        vault
            .set_oauth_token_for("google-gmail", Some("work"), &bundle)
            .unwrap();
        vault
            .set_oauth_token_for("google-gmail", Some("personal"), &bundle)
            .unwrap();
        assert_eq!(gw.list_plugin_oauth_accounts("google-gmail").len(), 2);
        gw.set_active_plugin_oauth_account("google-gmail", "work")
            .await
            .unwrap_or(()); // refresh call may fail offline, config still updates
        assert_eq!(
            gw.active_plugin_oauth_account("google-gmail").as_deref(),
            Some("work")
        );
        assert!(gw
            .remove_plugin_oauth_account("google-gmail", "work")
            .await
            .unwrap());
        assert_eq!(
            gw.active_plugin_oauth_account("google-gmail").as_deref(),
            Some("personal")
        );
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn disabled_skill_override_survives_restart_and_plugin_toggle() {
        struct EnvReset(Option<std::ffi::OsString>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                if let Some(prev) = self.0.take() {
                    std::env::set_var("WAYSTONE_DATA_DIR", prev);
                } else {
                    std::env::remove_var("WAYSTONE_DATA_DIR");
                }
            }
        }
        let _lock = DATA_DIR_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let _env_reset = EnvReset(std::env::var_os("WAYSTONE_DATA_DIR"));
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let db = Database::open_path(&dir.path().join("waystone.db")).unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();

        let mut cfg = AppConfig::default();
        cfg.plugins.entry("stripe".into()).or_default().enabled = true;
        cfg.skill_overrides
            .insert("stripe/stripe-best-practices".into(), false);

        let gw1 = McpGateway::new(db.clone(), cfg.clone(), vault.clone()).unwrap();
        let skill = gw1
            .skills()
            .get_skill("stripe/stripe-best-practices", false, false)
            .unwrap()
            .unwrap();
        assert!(!skill.available);

        // Simulate toggling plugin off and back on — disabled override must persist
        gw1.set_plugin_enabled("stripe", false).await.unwrap();
        gw1.set_plugin_enabled("stripe", true).await.unwrap();
        let after_toggle = gw1
            .skills()
            .get_skill("stripe/stripe-best-practices", false, false)
            .unwrap()
            .unwrap();
        assert!(!after_toggle.available);

        // Simulate restart / reinstall with same config & db
        let reloaded_cfg = gw1.config_snapshot();
        let gw2 = McpGateway::new(db, reloaded_cfg, vault).unwrap();
        let after_restart = gw2
            .skills()
            .get_skill("stripe/stripe-best-practices", false, false)
            .unwrap()
            .unwrap();
        assert!(!after_restart.available);
    }

    #[tokio::test]
    async fn in_memory_gateway_never_persists_config_to_disk() {
        struct EnvReset(Option<std::ffi::OsString>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                if let Some(prev) = self.0.take() {
                    std::env::set_var("WAYSTONE_DATA_DIR", prev);
                } else {
                    std::env::remove_var("WAYSTONE_DATA_DIR");
                }
            }
        }
        let _lock = DATA_DIR_LOCK.lock().await;
        let _env_reset = EnvReset(std::env::var_os("WAYSTONE_DATA_DIR"));
        std::env::remove_var("WAYSTONE_DATA_DIR");
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault).unwrap();
        assert!(!gw.persists_config());
        gw.update_config(|c| c.dark_mode = false).unwrap();
        assert!(!gw.config_snapshot().dark_mode);
    }

    #[test]
    fn keep_warm_backoff_exponentially_scales_and_caps_at_300s() {
        assert_eq!(keep_warm_backoff_secs(1), 30);
        assert_eq!(keep_warm_backoff_secs(2), 60);
        assert_eq!(keep_warm_backoff_secs(3), 120);
        assert_eq!(keep_warm_backoff_secs(4), 240);
        assert_eq!(keep_warm_backoff_secs(5), 300);
        assert_eq!(keep_warm_backoff_secs(10), 300);
    }

    #[tokio::test]
    async fn concurrent_get_or_spawn_stdio_spawns_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("count_spawn.py");
        let counter_file = dir.path().join("spawns.txt");
        let counter_escaped = counter_file.to_string_lossy().replace('\\', "\\\\");
        std::fs::write(
            &script,
            format!(
                r#"import sys, json
with open("{counter_escaped}", "a") as f:
    f.write("1\n")
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    if rid is None:
        continue
    m = req.get("method")
    if m == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"protocolVersion": "2025-03-26", "capabilities": {{"tools": {{}}}}}}}}
    elif m == "tools/call":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"content": [{{"type": "text", "text": "ok"}}], "isError": False}}}}
    else:
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{}}}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#
            ),
        )
        .unwrap();

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.custom_plugins.push(PluginManifest {
            id: "py-once".into(),
            name: "PyOnce".into(),
            description: "Test".into(),
            runtime: PluginRuntime::Stdio {
                command: if cfg!(windows) {
                    "python".into()
                } else {
                    "python3".into()
                },
                args: vec!["-u".into(), script.to_string_lossy().into_owned()],
                env_keys: Vec::new(),
            },
            default_enabled: true,
            category: "Test".into(),
            setup_url: None,
            setup_instructions: None,
            source_url: None,
            secret_required: false,
            bundled_skill_names: Vec::new(),
            custom: true,
        });
        let gw = McpGateway::new(db, cfg, vault).unwrap();
        let manifest = gw
            .all_manifests()
            .into_iter()
            .find(|m| m.id == "py-once")
            .unwrap();
        let ucfg = PluginUserConfig {
            enabled: true,
            ..Default::default()
        };

        let (c1, c2, c3) = tokio::join!(
            gw.get_or_spawn_stdio(&manifest, &ucfg),
            gw.get_or_spawn_stdio(&manifest, &ucfg),
            gw.get_or_spawn_stdio(&manifest, &ucfg),
        );
        c1.unwrap();
        c2.unwrap();
        c3.unwrap();
        gw.shutdown_all().await;

        let spawns = std::fs::read_to_string(&counter_file).unwrap();
        assert_eq!(spawns.lines().count(), 1);
    }

    #[test]
    fn gflow_is_in_default_plugins_and_deduplicates_legacy_custom_entry() {
        assert!(default_plugins().iter().any(|m| m.id == "gflow"));
        let db = Database::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.custom_plugins.push(PluginManifest {
            id: "gflow".into(),
            name: "gflow".into(),
            description: "Legacy custom".into(),
            runtime: PluginRuntime::Stdio {
                command: "gflow".into(),
                args: vec!["mcp".into(), "run".into()],
                env_keys: Vec::new(),
            },
            default_enabled: true,
            category: "Custom".into(),
            setup_url: None,
            setup_instructions: None,
            source_url: None,
            secret_required: false,
            bundled_skill_names: Vec::new(),
            custom: true,
        });
        let gw = McpGateway::new(db, cfg, vault).unwrap();
        let gflow_entries: Vec<_> = gw
            .all_manifests()
            .into_iter()
            .filter(|m| m.id == "gflow")
            .collect();
        assert_eq!(gflow_entries.len(), 1);
        assert!(!gflow_entries[0].custom);
    }

    #[tokio::test]
    async fn desktop_pilot_builtin_lifecycle_search_call_and_safe_mode() {
        struct EnvReset(Option<std::ffi::OsString>);
        impl Drop for EnvReset {
            fn drop(&mut self) {
                match &self.0 {
                    Some(prev) => std::env::set_var("WAYSTONE_DATA_DIR", prev),
                    None => std::env::remove_var("WAYSTONE_DATA_DIR"),
                }
            }
        }
        let _lock = DATA_DIR_LOCK.lock().await;
        let _env_reset = EnvReset(std::env::var_os("WAYSTONE_DATA_DIR"));
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let desktop_manifest = default_plugins()
            .into_iter()
            .find(|m| m.id == waystone_desktop::PLUGIN_ID)
            .expect("desktop-pilot should be in default_plugins");
        assert!(!desktop_manifest.default_enabled);
        assert_eq!(desktop_manifest.runtime, PluginRuntime::Builtin);

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault).unwrap();

        // Disabled by default -> no tools indexed and calls fail cleanly.
        let disabled_call = gw
            .call_discovered_tool("desktop-pilot__list_apps", json!({}))
            .await;
        assert!(disabled_call.is_error);

        let expected_dp_count = waystone_desktop::tools::tool_definitions().len();
        assert_eq!(expected_dp_count, 19);

        // Enable desktop-pilot -> supported tools indexed immediately in SQLite.
        gw.set_plugin_enabled("desktop-pilot", true).await.unwrap();
        let indexed = gw
            .db()
            .count_tools_for_plugins(&["desktop-pilot".into()])
            .unwrap();
        assert_eq!(indexed, expected_dp_count);

        // search_tools discovers desktop-pilot tools with schema.
        let search_click = gw.search_tools("desktop click", None, 10, true).unwrap();
        let click_tools = search_click["tools"].as_array().unwrap();
        assert!(click_tools
            .iter()
            .any(|t| t["qualified_name"] == "desktop-pilot__click" && t["input_schema"].is_object()));

        let search_apps = gw
            .search_tools("list apps", Some("desktop-pilot"), 10, false)
            .unwrap();
        assert!(search_apps["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["qualified_name"] == "desktop-pilot__list_apps"));

        // Case-insensitive plugin filter and empty query with plugin filter surface all tools (F-09).
        let search_all_dp = gw
            .search_tools("", Some("desktop-pilot"), 50, false)
            .unwrap();
        assert_eq!(search_all_dp["count"], expected_dp_count);
        let search_case_dp = gw
            .search_tools("", Some("Desktop-Pilot"), 50, false)
            .unwrap();
        assert_eq!(search_case_dp["count"], expected_dp_count);
        let bad_plugin_type = gw
            .handle_meta_tool_call("search_tools", json!({"query": "display", "plugin": 123}))
            .await;
        assert!(bad_plugin_type.is_error);

        let search_broad = gw
            .search_tools("mouse keyboard window screen app", Some("desktop-pilot"), 50, false)
            .unwrap();
        assert_eq!(search_broad["count"], expected_dp_count);

        // P8 / F-08: nonsense query (even containing "tool") returns 0 hits; empty query without plugin fails cleanly.
        let search_noise = gw
            .search_tools("zzzzqqqq nothing matches", None, 10, false)
            .unwrap();
        assert_eq!(search_noise["count"], 0);
        let search_tool_noise = gw
            .search_tools("zzzz-no-such-tool", None, 10, false)
            .unwrap();
        assert_eq!(search_tool_noise["count"], 0);
        assert!(gw.search_tools("", None, 10, false).is_err());

        // P6: schema validation rejects click_count=4 and limit=51.
        let bad_click = gw
            .call_discovered_tool(
                "desktop-pilot__click",
                json!({"app": "Notepad", "x": 10, "y": 10, "click_count": 4}),
            )
            .await;
        assert!(bad_click.is_error);
        let limit_err = gw
            .handle_meta_tool_call("search_tools", json!({"query": "test", "limit": 51}))
            .await;
        assert!(limit_err.is_error);

        // Global physical input is enabled by default; setting WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT="0" disables it.
        gw.update_config(|cfg| {
            cfg.plugins
                .entry("desktop-pilot".into())
                .or_default()
                .env
                .insert("WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT".into(), "0".into());
        })
        .unwrap();
        let global_res = gw
            .call_discovered_tool(
                "desktop-pilot__click",
                json!({"app": "NonExistentAppXYZ", "x": 10, "y": 10, "click_method": "global"}),
            )
            .await;
        assert!(global_res.is_error);

        // Enable Read-Only Safe Mode: observation tools allowed, action tools blocked.
        gw.set_plugin_read_only("desktop-pilot", true).unwrap();
        for action in [
            "click",
            "hover",
            "batch_actions",
            "press_key",
            "scroll",
            "drag",
            "perform_secondary_action",
            "type_text",
            "set_value",
            "focus_window",
            "move_window",
        ] {
            let reason = gw.is_tool_blocked("desktop-pilot", action);
            assert!(
                reason.is_some(),
                "Expected Read-Only Safe Mode to block `{action}`"
            );
        }
        for obs in [
            "list_displays",
            "capture_screen",
            "list_apps",
            "list_windows",
            "get_app_state",
            "query_elements",
            "wait_for_state",
            "annotate_screen",
        ] {
            assert!(
                gw.is_tool_blocked("desktop-pilot", obs).is_none(),
                "Expected Read-Only Safe Mode to allow `{obs}`"
            );
        }

        // Disable plugin -> clears cache and rejects calls.
        gw.set_plugin_enabled("desktop-pilot", false).await.unwrap();
        let after_disable = gw
            .call_discovered_tool("desktop-pilot__list_apps", json!({}))
            .await;
        assert!(after_disable.is_error);
    }

    #[tokio::test]
    async fn plugin_states_returns_builtin_and_custom_plugins_sorted_alphabetically() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.enc")).unwrap();
        let mut cfg = AppConfig::default();
        let (custom_a, _) = write_mock_tool_plugin(dir.path(), "alpha-custom", "alpha Custom", false);
        let (custom_z, _) = write_mock_tool_plugin(dir.path(), "zeta-custom", "Zeta Custom", false);
        cfg.custom_plugins.push(custom_z);
        cfg.custom_plugins.push(custom_a);
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        let states = gw.plugin_states().await;
        let names: Vec<String> = states.iter().map(|s| s.manifest.name.clone()).collect();
        let mut expected = names.clone();
        expected.sort_by_key(|a| a.to_lowercase());
        assert_eq!(names, expected);
        assert!(names.contains(&"alpha Custom".to_string()));
        assert!(names.contains(&"Zeta Custom".to_string()));
    }

    #[tokio::test]
    async fn search_tools_ts_signatures_and_on_demand_waystone_builtins() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.enc")).unwrap();
        let (mock_time, _) = write_mock_tool_plugin(dir.path(), "mock-time", "Mock Time", true);
        let mut cfg = AppConfig::default();
        cfg.custom_plugins.push(mock_time);
        cfg.plugins.entry("mock-time".into()).or_default().enabled = true;
        let gw = McpGateway::new(db, cfg, vault).unwrap();
        gw.refresh_plugin_tools("mock-time").await.unwrap();
        let res_ts = gw
            .handle_meta_tool_call("search_tools", json!({"query": "current time", "kind": "tools"}))
            .await;
        assert!(!res_ts.is_error);
        let val_ts: Value = serde_json::from_str(res_ts.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(val_ts["tools"][0]["qualified_name"], "mock-time__get_current_time");
        assert!(val_ts["tools"][0]["signature"]
            .as_str()
            .unwrap()
            .contains("mock-time__get_current_time(args"));
        assert!(val_ts["tools"][0].get("input_schema").is_none());

        // Explicit schema_format: "json" and "none", plus include_schema: false compat
        let res_json = gw
            .handle_meta_tool_call(
                "search_tools",
                json!({"query": "current time", "kind": "tools", "schema_format": "json"}),
            )
            .await;
        let val_json: Value =
            serde_json::from_str(res_json.content[0].text.as_deref().unwrap()).unwrap();
        assert!(val_json["tools"][0]["input_schema"].is_object());
        assert!(val_json["tools"][0].get("signature").is_none());

        let res_none = gw
            .handle_meta_tool_call(
                "search_tools",
                json!({"query": "current time", "kind": "tools", "include_schema": false}),
            )
            .await;
        let val_none: Value =
            serde_json::from_str(res_none.content[0].text.as_deref().unwrap()).unwrap();
        assert!(val_none["tools"][0].get("input_schema").is_none());
        assert!(val_none["tools"][0].get("signature").is_none());

        // On-demand built-in control tools are discoverable via search_tools
        let res_waystone = gw
            .handle_meta_tool_call("search_tools", json!({"query": "add plugin", "plugin": "waystone"}))
            .await;
        let val_ws: Value =
            serde_json::from_str(res_waystone.content[0].text.as_deref().unwrap()).unwrap();
        assert!(val_ws["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["qualified_name"] == "waystone__add_plugin"));
        assert!(val_ws.get("unindexed_enabled_plugins").is_none());

        // Unrelated queries do not surface waystone built-ins
        let res_noise = gw
            .handle_meta_tool_call("search_tools", json!({"query": "zzzz-nonexistent"}))
            .await;
        let val_noise: Value =
            serde_json::from_str(res_noise.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(val_noise["count"], 0);
    }

    #[tokio::test]
    async fn call_tool_supports_skill_prefix_and_waystone_builtins() {
        let _lock = DATA_DIR_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.enc")).unwrap();
        let (mock_diag, _) = write_mock_tool_plugin(dir.path(), "mock-diag", "Mock Diag", false);
        let mut cfg = AppConfig::default();
        cfg.custom_plugins.push(mock_diag);
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        gw.update_config(|c| {
            c.plugins.entry("stripe".into()).or_default().enabled = true;
        })
        .unwrap();
        gw.db().set_plugin_skills_availability("stripe", true).unwrap();

        // 1. skill:<qualified_name> shortcut via call_tool
        let skill_res = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "skill:stripe/stripe-best-practices"}),
            )
            .await;
        assert!(!skill_res.is_error);
        assert!(skill_res.content[0]
            .text
            .as_deref()
            .unwrap()
            .contains("stripe-best-practices"));

        // 2. waystone__load_skill via call_tool
        let builtin_skill = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "waystone__load_skill", "arguments": {"qualified_name": "stripe/stripe-best-practices"}}),
            )
            .await;
        assert!(!builtin_skill.is_error);

        // 3. waystone__add_plugin & waystone__remove_plugin via call_tool
        let add_res = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "waystone__add_plugin", "arguments": {"name": "mock-diag"}}),
            )
            .await;
        assert!(!add_res.is_error);
        assert!(gw.enabled_plugin_ids().contains(&"mock-diag".to_string()));

        let rem_res = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "waystone__remove_plugin", "arguments": {"name": "mock-diag"}}),
            )
            .await;
        assert!(!rem_res.is_error);
        assert!(!gw.enabled_plugin_ids().contains(&"mock-diag".to_string()));
    }

    #[tokio::test]
    async fn code_mode_quickjs_sandbox_chains_parallel_calls_and_enforces_guardrails() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.enc")).unwrap();
        let (mock_time, _) = write_mock_tool_plugin(dir.path(), "mock-time", "Mock Time", true);
        let mut cfg = AppConfig::default();
        cfg.custom_plugins.push(mock_time);
        cfg.plugins.entry("mock-time".into()).or_default().enabled = true;
        let gw = McpGateway::new(db, cfg, vault).unwrap();
        gw.refresh_plugin_tools("mock-time").await.unwrap();

        // 1. Parallel Promise.all + search() + console.log
        let res = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({
                    "code": r#"
                        const found = await search("current time", { kind: "tools" });
                        const [a, b] = await Promise.all([
                            call("mock-time__get_current_time", { timezone: "UTC" }),
                            call("mock-time__get_current_time", { timezone: "Asia/Tokyo" }),
                        ]);
                        console.log("count:", found.count);
                        return { a, b };
                    "#
                }),
            )
            .await;
        assert!(!res.is_error, "unexpected error: {:?}", res.content);
        let payload: Value = serde_json::from_str(res.content[0].text.as_deref().unwrap()).unwrap();
        assert!(payload["result"]["a"].to_string().contains("UTC"));
        assert!(payload["result"]["b"].to_string().contains("Asia/Tokyo"));
        assert_eq!(payload["logs"][0], "count: 1");

        // 2. Blocks plugin management inside Code Mode
        let blocked = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({ "code": "return await call('waystone__add_plugin', { name: 'github' });" }),
            )
            .await;
        assert!(blocked.is_error);
        assert!(blocked.content[0]
            .text
            .as_deref()
            .unwrap()
            .contains("cannot be invoked inside Code Mode"));

        // 3. Rejects passing both name and code
        let both = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({ "name": "mock-time__get_current_time", "code": "return 1;" }),
            )
            .await;
        assert!(both.is_error);

        // 4. Aborts infinite loop via interrupt handler timeout without hanging
        let timed_out = gw
            .execute_code(
                "while (true) {}",
                CodeExecLimits {
                    timeout: Duration::from_millis(120),
                    ..Default::default()
                },
            )
            .await;
        assert!(timed_out.is_error);

        // 5. Aborts memory bomb cleanly without crashing the host process
        let oom = gw
            .execute_code(
                "const arr = []; for (let i = 0; i < 1000000; i++) { arr.push('x'.repeat(1024)); } return arr.length;",
                CodeExecLimits {
                    memory_limit_bytes: 2 * 1024 * 1024,
                    ..Default::default()
                },
            )
            .await;
        assert!(oom.is_error);

        // 6. Enforces max_tool_calls limit
        let capped = gw
            .execute_code(
                "for (let i = 0; i < 5; i++) { await call('mock-time__get_current_time', { timezone: 'UTC' }); } return true;",
                CodeExecLimits {
                    max_tool_calls: 2,
                    ..Default::default()
                },
            )
            .await;
        assert!(capped.is_error);
        assert!(capped.content[0]
            .text
            .as_deref()
            .unwrap()
            .contains("max tool calls limit"));

        // 7. Scratchpad readResult() inside Code Mode
        let big_rows: Vec<Value> = (0..600)
            .map(|i| json!({ "id": i, "label": format!("row-{i}-padding-text-for-threshold") }))
            .collect();
        let big_raw = serde_json::to_string(&json!({ "rows": big_rows })).unwrap();
        let rid = gw.scratchpad().store(
            "mock__big",
            big_raw.clone(),
            serde_json::from_str(&big_raw).ok(),
        );
        let filtered = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({
                    "code": format!(
                        "const d = await readResult('{rid}'); return d.rows.filter(r => r.id >= 598);"
                    )
                }),
            )
            .await;
        assert!(!filtered.is_error);
        let filtered_json: Value =
            serde_json::from_str(filtered.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(filtered_json.as_array().unwrap().len(), 2);
        assert_eq!(filtered_json[0]["id"], 598);

        // 8. Cross-turn saveVar / getVar / listVars / deleteVar
        let save_res = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({ "code": "await saveVar('ids', [10, 20, 30]); return await listVars();" }),
            )
            .await;
        assert!(!save_res.is_error);
        assert_eq!(save_res.content[0].text.as_deref(), Some("[\"ids\"]"));

        let get_res = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({ "code": "const v = await getVar('ids'); const ok = await deleteVar('ids'); return { v, ok };" }),
            )
            .await;
        assert!(!get_res.is_error);
        let get_val: Value =
            serde_json::from_str(get_res.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(get_val["v"], json!([10, 20, 30]));
        assert_eq!(get_val["ok"], true);
    }

    #[tokio::test]
    async fn search_tools_and_load_skill_emit_compact_payloads_and_raw_markdown() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.enc")).unwrap();
        let (mock_time, _) = write_mock_tool_plugin(dir.path(), "mock-time", "Mock Time", true);
        let mut cfg = AppConfig::default();
        cfg.custom_plugins.push(mock_time);
        cfg.plugins.entry("mock-time".into()).or_default().enabled = true;
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        let long_desc = "A".repeat(300);
        gw.db()
            .replace_plugin_tools(
                "mock-time",
                &[ToolRecord {
                    qualified_name: "mock-time__verbose_tool".into(),
                    plugin_id: "mock-time".into(),
                    tool_name: "verbose_tool".into(),
                    description: long_desc,
                    input_schema: json!({"type": "object"}),
                    updated_at: "2026-12-14T00:00:00Z".into(),
                }],
            )
            .unwrap();

        let res = gw
            .handle_meta_tool_call("search_tools", json!({"query": "verbose_tool"}))
            .await;
        assert!(!res.is_error);
        let raw_text = res.content[0].text.as_deref().unwrap();
        // Minified JSON (no pretty newlines)
        assert!(!raw_text.contains('\n'));
        let parsed: Value = serde_json::from_str(raw_text).unwrap();
        // Empty skills omitted in kind == "all"
        assert!(parsed.get("skills").is_none());
        let t0 = &parsed["tools"][0];
        assert_eq!(t0["qualified_name"], "mock-time__verbose_tool");
        assert!(t0.get("plugin").is_none());
        assert!(t0.get("tool_name").is_none());
        assert!(t0.get("score").is_none());
        assert!(t0["description"].as_str().unwrap().chars().count() <= 163);
        assert!(t0["description"].as_str().unwrap().ends_with("..."));

        // load_skill / skill:<name> returns raw Markdown instead of escaped JSON
        gw.update_config(|c| {
            c.plugins.entry("stripe".into()).or_default().enabled = true;
        })
        .unwrap();
        gw.db().set_plugin_skills_availability("stripe", true).unwrap();
        let md_res = gw
            .handle_meta_tool_call("call_tool", json!({"name": "skill:stripe/stripe-best-practices"}))
            .await;
        assert!(!md_res.is_error);
        let md = md_res.content[0].text.as_deref().unwrap();
        assert!(md.starts_with("# stripe/stripe-best-practices\n\n"));
        assert!(!md.starts_with('{'));
    }
}