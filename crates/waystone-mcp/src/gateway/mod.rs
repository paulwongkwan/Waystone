pub mod approval;
mod custom_json;
mod lifecycle;
mod oauth_bridge;
mod rpc;
pub mod safety;
mod schema_validate;
mod search_tools;
mod skills_rpc;
#[cfg(test)]
mod tests;

pub use approval::{
    ApprovalBroker, ApprovalDecision, ApprovalEvent, GatewayMetrics, PendingApprovalRequest,
};
pub use custom_json::parse_custom_mcp_json;
use custom_json::{slugify_plugin_id, toggle_vec_item};
pub use safety::{is_write_or_destructive_tool, validate_remote_mcp_url};
pub use search_tools::{
    gateway_meta_tools, gateway_meta_tools_for, sample_arguments_from_schema,
};
use anyhow::Result;
use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Mutex as AsyncMutex};
use waystone_core::{
    AppConfig, Database, PluginManifest, PluginRuntime, SecretVault,
    ToolRecord,
};
use waystone_skills::SkillCatalog;

use crate::catalog::{default_plugins, sync_bundled_plugin_skills};
use crate::job::{runtime_available, WindowsJobObject};
use crate::oauth::OAuthManager;
use crate::protocol::McpCallToolResult;
use crate::scratchpad::ResultScratchpad;
use crate::transport::http::HttpMcpClient;
use crate::transport::stdio::StdioClient;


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
    pub oauth_expires_at: Option<i64>,
    pub oauth_has_refresh_token: bool,
    pub oauth_scopes: Option<String>,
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
    approval: Arc<ApprovalBroker>,
    metrics: Arc<GatewayMetrics>,
    runtime_cache: RwLock<HashMap<String, (bool, Instant)>>,
    plugin_sems: AsyncMutex<HashMap<String, (usize, Arc<tokio::sync::Semaphore>)>>,
    read_cache: AsyncMutex<HashMap<String, (McpCallToolResult, Instant)>>,
    rate_limits: std::sync::Mutex<HashMap<String, VecDeque<Instant>>>,
    inflight_cancels: AsyncMutex<HashMap<(String, String), Arc<std::sync::atomic::AtomicBool>>>,
    log_level: RwLock<String>,
}

impl McpGateway {
    pub fn new(db: Database, config: AppConfig, vault: SecretVault) -> Result<Arc<Self>> {
        let skills = SkillCatalog::new(db.clone());
        let oauth = OAuthManager::new(vault.clone());
        let job = WindowsJobObject::new().ok();
        let (plugins_changed_tx, _) = broadcast::channel(64);
        let persist_config = !db.is_in_memory() || std::env::var_os("WAYSTONE_DATA_DIR").is_some();
        let (approval, _) = ApprovalBroker::new();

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
            approval: Arc::new(approval),
            metrics: Arc::new(GatewayMetrics::default()),
            runtime_cache: RwLock::new(HashMap::new()),
            plugin_sems: AsyncMutex::new(HashMap::new()),
            read_cache: AsyncMutex::new(HashMap::new()),
            rate_limits: std::sync::Mutex::new(HashMap::new()),
            inflight_cancels: AsyncMutex::new(HashMap::new()),
            log_level: RwLock::new("info".to_string()),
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
                                annotations: t
                                    .annotations
                                    .and_then(|v| serde_json::from_value(v).ok()),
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

    pub(super) fn check_plugin_rate_limit(
        &self,
        plugin_id: &str,
        max_per_min: Option<u32>,
    ) -> std::result::Result<(), String> {
        let Some(limit) = max_per_min.filter(|&n| n > 0) else {
            return Ok(());
        };
        let now = Instant::now();
        let mut guard = self.rate_limits.lock().unwrap_or_else(|e| e.into_inner());
        let q = guard.entry(plugin_id.to_string()).or_default();
        while let Some(&front) = q.front() {
            if now.duration_since(front) >= Duration::from_secs(60) {
                q.pop_front();
            } else {
                break;
            }
        }
        if q.len() >= limit as usize {
            return Err(format!(
                "Plugin `{plugin_id}` exceeded rate limit of {limit} calls/min."
            ));
        }
        q.push_back(now);
        Ok(())
    }

    pub(super) async fn acquire_plugin_permit(
        &self,
        plugin_id: &str,
        max_concurrency: Option<usize>,
    ) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let limit = max_concurrency.filter(|&n| n > 0)?;
        let sem = {
            let mut guard = self.plugin_sems.lock().await;
            match guard.get(plugin_id) {
                Some((existing_limit, existing_sem)) if *existing_limit == limit => {
                    Arc::clone(existing_sem)
                }
                _ => {
                    let fresh = Arc::new(tokio::sync::Semaphore::new(limit));
                    guard.insert(plugin_id.to_string(), (limit, Arc::clone(&fresh)));
                    fresh
                }
            }
        };
        sem.acquire_owned().await.ok()
    }

    pub(super) async fn read_cache_get(
        &self,
        plugin_id: &str,
        tool_name: &str,
        args: &Value,
    ) -> Option<McpCallToolResult> {
        let key = format!(
            "{plugin_id}::{tool_name}::{}",
            serde_json::to_string(args).unwrap_or_default()
        );
        let now = Instant::now();
        let mut guard = self.read_cache.lock().await;
        if let Some((res, ts)) = guard.get(&key) {
            if now.duration_since(*ts) < Duration::from_secs(15) {
                self.metrics
                    .read_cache_hits
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Some(res.clone());
            }
            guard.remove(&key);
        }
        None
    }

    pub(super) async fn read_cache_put(
        &self,
        plugin_id: &str,
        tool_name: &str,
        args: &Value,
        res: McpCallToolResult,
    ) {
        let key = format!(
            "{plugin_id}::{tool_name}::{}",
            serde_json::to_string(args).unwrap_or_default()
        );
        let mut guard = self.read_cache.lock().await;
        if guard.len() >= 256 {
            let now = Instant::now();
            guard.retain(|_, (_, ts)| now.duration_since(*ts) < Duration::from_secs(15));
            if guard.len() >= 256 {
                if let Some(oldest_key) = guard.keys().next().cloned() {
                    guard.remove(&oldest_key);
                }
            }
        }
        guard.insert(key, (res, Instant::now()));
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

    pub fn approval_broker(&self) -> &Arc<ApprovalBroker> {
        &self.approval
    }

    pub fn metrics(&self) -> &Arc<GatewayMetrics> {
        &self.metrics
    }

    pub fn log_level(&self) -> String {
        self.log_level
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn is_runtime_available_cached(&self, cmd: &str) -> bool {
        if let Ok(guard) = self.runtime_cache.read() {
            if let Some((ok, ts)) = guard.get(cmd) {
                if ts.elapsed() < Duration::from_secs(30) {
                    return *ok;
                }
            }
        }
        let ok = runtime_available(cmd);
        if let Ok(mut guard) = self.runtime_cache.write() {
            guard.insert(cmd.to_string(), (ok, Instant::now()));
        }
        ok
    }

    pub fn is_tool_mutating(&self, raw_name: &str) -> bool {
        if let Ok((pid, tool_name)) = self.resolve_tool_target(raw_name) {
            let qname = format!("{pid}__{tool_name}");
            let ann = self
                .db
                .get_tool_by_qualified_name(&qname)
                .ok()
                .flatten()
                .and_then(|t| t.annotations);
            return safety::is_tool_mutating_with_annotations(&tool_name, ann.as_ref(), false);
        }
        is_write_or_destructive_tool(raw_name)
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
        if ucfg.read_only_mode {
            let qname = format!("{plugin_id}__{tool_name}");
            let ann = self
                .db
                .get_tool_by_qualified_name(&qname)
                .ok()
                .flatten()
                .and_then(|t| t.annotations);
            if safety::is_tool_mutating_with_annotations(tool_name, ann.as_ref(), true) {
                return Some(format!(
                    "Tool `{plugin_id}__{tool_name}` is blocked because `{plugin_id}` is in Read-Only Safe Mode."
                ));
            }
        }
        None
    }

    pub fn tool_requires_approval(&self, plugin_id: &str, tool_name: &str) -> bool {
        let cfg = self.read_config();
        cfg.plugins
            .get(plugin_id)
            .is_some_and(|p| p.require_approval_tools.iter().any(|t| t == tool_name))
    }

    pub(super) fn plugin_entry_preserving_default<'a>(
        &self,
        cfg: &'a mut AppConfig,
        plugin_id: &str,
    ) -> &'a mut waystone_core::PluginUserConfig {
        let default_enabled = self
            .all_manifests_from_cfg(cfg)
            .into_iter()
            .find(|m| m.id == plugin_id)
            .map(|m| m.default_enabled)
            .unwrap_or(false);
        cfg.plugins
            .entry(plugin_id.to_string())
            .or_insert_with(|| waystone_core::PluginUserConfig {
                enabled: default_enabled,
                ..Default::default()
            })
    }

    pub fn set_tool_requires_approval(
        &self,
        plugin_id: &str,
        tool_name: &str,
        require: bool,
    ) -> Result<()> {
        self.update_config(|cfg| {
            let entry = self.plugin_entry_preserving_default(cfg, plugin_id);
            entry.require_approval_tools.retain(|t| t != tool_name);
            if require {
                entry.require_approval_tools.push(tool_name.to_string());
            }
        })?;
        Ok(())
    }

    pub fn set_plugin_read_only(&self, plugin_id: &str, read_only: bool) -> Result<()> {
        self.update_config(|cfg| {
            self.plugin_entry_preserving_default(cfg, plugin_id)
                .read_only_mode = read_only;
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
            let ucfg = self.plugin_entry_preserving_default(cfg, plugin_id);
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
        self.try_update_config(|cfg| {
            f(cfg);
            Ok(())
        })
    }

    pub(super) fn try_update_config<F>(&self, f: F) -> Result<AppConfig>
    where
        F: FnOnce(&mut AppConfig) -> Result<()>,
    {
        // Transactional: mutate a copy, persist it, and only then publish it in memory,
        // so a failed validation or save never leaves the UI showing inconsistent state.
        let mut guard = self.write_config();
        let mut next = guard.clone();
        f(&mut next)?;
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
            "Waystone MCP Gateway: use `search_tools` to find tools, skills, and `waystone__*` plugin tools. Returned `qualified_name` values are not direct top-level MCP tools — invoke them via `call_tool(name, arguments)`, `call_tool(name: \"skill:<qualified_name>\")` after `search_tools(kind: \"skills\")`, or JS `code` mode (`await call(name, args)`).".into()
        } else {
            "Waystone MCP Gateway: use `search_tools` to discover enabled tools (TS signatures), skills (`kind: \"skills\"`), and `waystone__*` tools. Returned `qualified_name` values are not direct top-level MCP tools — invoke them via `call_tool(name, arguments)`, `call_tool(name: \"skill:<qualified_name>\")`, or JS `code` mode (prefer `code` mode for `list_*`/`search_*`/multi-step filtering and `saveVar`/`getVar`).".into()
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
}

