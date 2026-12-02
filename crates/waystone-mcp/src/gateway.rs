use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;
use waystone_core::{
    rank_documents, AppConfig, AuthMode, Database, PluginManifest, PluginRuntime,
    PluginUserConfig, SearchCandidate, SecretVault, ToolRecord,
};
use waystone_skills::{SkillCatalog, SkillFilter, SkillListQuery, SortBy};

use crate::builtins::{builtin_tools, call_builtin};
use crate::catalog::{default_plugins, sync_bundled_plugin_skills};
use crate::job::{runtime_available, WindowsJobObject};
use crate::oauth::OAuthManager;
use crate::protocol::{
    JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef,
};
use crate::transport::http::HttpMcpClient;
use crate::transport::stdio::StdioClient;

struct RunningStdio {
    client: Arc<StdioClient>,
    last_used: Instant,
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
    pub secret_configured: bool,
    pub indexed_tools: usize,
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
    job: Option<WindowsJobObject>,
    stdio_pool: AsyncMutex<HashMap<String, RunningStdio>>,
    plugin_errors: RwLock<HashMap<String, String>>,
}

impl McpGateway {
    pub fn new(db: Database, config: AppConfig, vault: SecretVault) -> Result<Arc<Self>> {
        let skills = SkillCatalog::new(db.clone());
        let oauth = OAuthManager::new(vault.clone());
        let job = WindowsJobObject::new().ok();

        let gw = Arc::new(Self {
            db,
            config: RwLock::new(config),
            vault,
            oauth,
            skills,
            http_client: HttpMcpClient::new(),
            job,
            stdio_pool: AsyncMutex::new(HashMap::new()),
            plugin_errors: RwLock::new(HashMap::new()),
        });

        gw.seed_builtin_tool_cache()?;
        {
            let cfg = gw.config.read().unwrap().clone();
            let manifests = gw.all_manifests_from_cfg(&cfg);
            let _ = sync_bundled_plugin_skills(&gw.db, &cfg, &manifests);
        }

        Ok(gw)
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

    pub fn config_snapshot(&self) -> AppConfig {
        self.config.read().unwrap().clone()
    }

    pub fn update_config<F>(&self, f: F) -> Result<AppConfig>
    where
        F: FnOnce(&mut AppConfig),
    {
        let mut cfg = self.config.write().unwrap();
        f(&mut cfg);
        cfg.save()?;
        Ok(cfg.clone())
    }

    pub fn all_manifests(&self) -> Vec<PluginManifest> {
        let cfg = self.config.read().unwrap();
        self.all_manifests_from_cfg(&cfg)
    }

    fn all_manifests_from_cfg(&self, cfg: &AppConfig) -> Vec<PluginManifest> {
        let mut list = default_plugins();
        list.extend(cfg.custom_plugins.clone());
        list
    }

    pub fn enabled_manifests(&self) -> Vec<PluginManifest> {
        let cfg = self.config.read().unwrap();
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

    /// Concise dynamic instructions returned during MCP `initialize` so clients know
    /// which MCP servers are currently enabled inside Waystone without loading every schema.
    pub fn build_mcp_instructions(&self) -> String {
        let enabled = self.enabled_manifests();
        if enabled.is_empty() {
            return "Waystone MCP Gateway provides lazy-loaded MCP tools and Agent Skills via search_tools, call_tool, search_skills, and get_skill.".into();
        }
        let mut out = String::from(
            "Waystone aggregates enabled MCP servers behind compact discovery tools (`search_tools` -> `call_tool`) and playbooks (`search_skills` -> `get_skill`).\nCurrently enabled MCP servers:\n",
        );
        for m in &enabled {
            out.push_str(&format!("- {} ({}, {}): {}\n", m.name, m.id, m.category, m.description));
        }
        out.push_str(
            "Always call `search_tools` (optionally filtered by `plugin` ID) before assuming any of these integrations is unavailable.",
        );
        out
    }

    pub fn seed_builtin_tool_cache(&self) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        for m in self.all_manifests() {
            if matches!(m.runtime, PluginRuntime::Builtin) {
                let tools: Vec<ToolRecord> = builtin_tools(&m.id)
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
                self.db.replace_plugin_tools(&m.id, &tools)?;
            }
        }
        Ok(())
    }

    pub async fn plugin_states(&self) -> Vec<PluginRuntimeState> {
        let cfg = self.config_snapshot();
        let manifests = self.all_manifests_from_cfg(&cfg);
        let running_ids: Vec<String> = {
            let pool = self.stdio_pool.lock().await;
            pool.keys().cloned().collect()
        };
        let errors = self.plugin_errors.read().unwrap().clone();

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
            let oauth_signed_in = if requires_oauth {
                self.vault.has_oauth_token(&m.id)
            } else {
                false
            };
            let secret_configured = match &m.runtime {
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::BearerSecret { secret_key, .. },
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
                    .first()
                    .and_then(|k| self.vault.get(&format!("secret:{}:{k}", m.id)))
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false),
                _ => false,
            };
            let indexed_tools = self
                .db
                .count_tools_for_plugins(std::slice::from_ref(&m.id))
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
                secret_configured,
                indexed_tools,
            });
        }
        out
    }

    pub async fn set_plugin_enabled(&self, plugin_id: &str, enabled: bool) -> Result<()> {
        self.update_config(|cfg| {
            let entry = cfg.plugins.entry(plugin_id.to_string()).or_default();
            entry.enabled = enabled;
        })?;
        self.db.set_plugin_skills_availability(plugin_id, enabled)?;
        self.db.bump_catalog_revision(None)?;

        if !enabled {
            self.stop_stdio_plugin(plugin_id).await;
        } else {
            // Best-effort tool cache warm on enable; if missing runtime or OAuth, record error without failing toggle.
            if let Err(err) = self.refresh_plugin_tools(plugin_id).await {
                tracing::warn!("Tool refresh on enable `{plugin_id}`: {err}");
                self.plugin_errors
                    .write()
                    .unwrap()
                    .insert(plugin_id.to_string(), err.to_string());
            } else {
                self.plugin_errors.write().unwrap().remove(plugin_id);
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
                {
                    let mut pool = gw.stdio_pool.lock().await;
                    let ids: Vec<String> = pool.keys().cloned().collect();
                    for id in ids {
                        let keep_warm = cfg.plugins.get(&id).map(|c| c.keep_warm).unwrap_or(false);
                        if keep_warm {
                            continue;
                        }
                        if let Some(entry) = pool.get(&id) {
                            if entry.last_used.elapsed() >= ttl || !entry.client.is_alive().await {
                                if let Some(removed) = pool.remove(&id) {
                                    to_stop.push((id, removed));
                                }
                            }
                        }
                    }
                }
                for (id, entry) in to_stop {
                    tracing::info!("Idle-reaping stdio MCP plugin `{id}` to free RAM");
                    entry.client.shutdown().await;
                }
            }
        });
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

        let raw_tools: Vec<McpToolDef> = match &manifest.runtime {
            PluginRuntime::Builtin => builtin_tools(&manifest.id),
            PluginRuntime::Stdio { .. } => {
                let client = self.get_or_spawn_stdio(&manifest, &user_cfg).await?;
                client.list_tools().await?
            }
            PluginRuntime::RemoteHttp { url, auth_mode } => {
                let bearer = self.resolve_bearer(&manifest.id, auth_mode).await?;
                self.http_client.list_tools(url, bearer.as_deref()).await?
            }
        };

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
        self.plugin_errors.write().unwrap().remove(plugin_id);
        Ok(count)
    }

    async fn resolve_bearer(&self, plugin_id: &str, auth_mode: &AuthMode) -> Result<Option<String>> {
        match auth_mode {
            AuthMode::None => Ok(None),
            AuthMode::OAuth2 { .. } => {
                let tok = self.oauth.get_valid_access_token(plugin_id).await?;
                if tok.is_none() {
                    // Also allow optional personal access token stored under `pat:<plugin>`
                    if let Some(pat) = self.vault.get(&format!("pat:{plugin_id}")) {
                        return Ok(Some(pat));
                    }
                }
                Ok(tok)
            }
            AuthMode::BearerSecret { secret_key, .. } => {
                Ok(self.vault.get(&format!("secret:{plugin_id}:{secret_key}")))
            }
        }
    }

    async fn get_or_spawn_stdio(
        &self,
        manifest: &PluginManifest,
        user_cfg: &PluginUserConfig,
    ) -> Result<Arc<StdioClient>> {
        {
            let mut pool = self.stdio_pool.lock().await;
            if let Some(existing) = pool.get_mut(&manifest.id) {
                if existing.client.is_alive().await {
                    existing.last_used = Instant::now();
                    return Ok(Arc::clone(&existing.client));
                }
                pool.remove(&manifest.id);
            }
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

        let client = Arc::new(
            StdioClient::spawn_and_initialize(command, &merged_args, &env_map, self.job.as_ref())
                .await?,
        );

        let mut pool = self.stdio_pool.lock().await;
        pool.insert(
            manifest.id.clone(),
            RunningStdio {
                client: Arc::clone(&client),
                last_used: Instant::now(),
            },
        );
        Ok(client)
    }

    /// Starts Chrome OAuth 2.1 login for an OAuth-enabled remote plugin.
    pub async fn start_plugin_oauth(&self, plugin_id: &str) -> Result<String> {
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

        let cid = user_cfg.oauth_client_id.as_deref().or(client_id.as_deref());
        self.oauth
            .start_chrome_login(
                plugin_id,
                url,
                cfg.port,
                scopes,
                cid,
                authorization_endpoint.as_deref(),
                token_endpoint.as_deref(),
                cfg.chrome_path.as_deref(),
            )
            .await
    }

    /// Handles an incoming MCP JSON-RPC 2.0 request (Streamable HTTP `/mcp` & `waystone.exe stdio`).
    pub async fn handle_rpc(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        // Notifications have no id and expect no JSON-RPC response.
        let is_notification = req.id.is_none() || req.method.starts_with("notifications/");
        let id = req.id.clone();

        let result: Result<Value> = match req.method.as_str() {
            "initialize" => Ok(json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {
                    "tools": { "listChanged": true },
                    "resources": { "subscribe": false, "listChanged": true }
                },
                "serverInfo": {
                    "name": "Waystone",
                    "version": "0.1.0"
                },
                "instructions": self.build_mcp_instructions()
            })),
            "ping" => Ok(json!({})),
            "notifications/initialized" => return None,
            "tools/list" => Ok(json!({ "tools": gateway_meta_tools_for(&self.enabled_manifests()) })),
            "tools/call" => {
                let params = req.params.unwrap_or(Value::Null);
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let call_res = self.handle_meta_tool_call(name, args).await;
                Ok(serde_json::to_value(call_res).unwrap_or(Value::Null))
            }
            "resources/list" => {
                let list = self
                    .skills
                    .list_skills(&SkillListQuery {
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
                    });
                let resources: Vec<Value> = list
                    .items
                    .into_iter()
                    .map(|s| {
                        json!({
                            "uri": format!("skill://{}", s.qualified_name),
                            "name": s.qualified_name,
                            "description": s.description,
                            "mimeType": "text/markdown"
                        })
                    })
                    .collect();
                Ok(json!({ "resources": resources }))
            }
            "resources/read" => {
                let uri = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("uri"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let qname = uri.strip_prefix("skill://").unwrap_or(uri);
                match self.skills.get_skill(qname, true, true) {
                    Ok(Some(detail)) => Ok(json!({
                        "contents": [{
                            "uri": format!("skill://{}", detail.qualified_name),
                            "mimeType": "text/markdown",
                            "text": detail.content.unwrap_or_default()
                        }]
                    })),
                    Ok(None) => Err(anyhow::anyhow!("Skill resource not found: {qname}")),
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

    async fn handle_meta_tool_call(&self, name: &str, args: Value) -> McpCallToolResult {
        let start = Instant::now();
        match name {
            "search_tools" => {
                let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                let plugin_filter = args
                    .get("plugin")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let limit = args
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10)
                    .clamp(1, 50) as usize;
                let include_schema = args
                    .get("include_schema")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);

                let res = self.search_tools(query, plugin_filter, limit, include_schema);
                let ms = start.elapsed().as_millis() as i64;
                match res {
                    Ok(val) => {
                        let _ = self.db.log_audit("search_tools", query, plugin_filter, ms, true, "ok");
                        McpCallToolResult::json_text(&val)
                    }
                    Err(err) => {
                        let _ = self.db.log_audit("search_tools", query, plugin_filter, ms, false, &err.to_string());
                        McpCallToolResult::error(err.to_string())
                    }
                }
            }
            "call_tool" => {
                let tool_name = args
                    .get("name")
                    .or_else(|| args.get("tool"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let tool_args = args
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                self.call_discovered_tool(tool_name, tool_args).await
            }
            "search_skills" => {
                let query_str = args
                    .get("query")
                    .and_then(|v| v.as_str())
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
                let plugin = args
                    .get("plugin")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                let sort = match args.get("sort").and_then(|v| v.as_str()) {
                    Some("usage") => SortBy::Usage,
                    _ => SortBy::Name,
                };
                let limit = args
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(10)
                    .clamp(1, 50) as usize;

                let filter = SkillFilter {
                    q: query_str,
                    tags,
                    category,
                    owner,
                    plugin,
                    source: None,
                    available_only: Some(true),
                };
                let list_q = SkillListQuery {
                    filter: filter.clone(),
                    sort,
                    order: None,
                    page: 1,
                    page_size: limit,
                };

                let ms = start.elapsed().as_millis() as i64;
                match (self.skills.list_skills(&list_q), self.skills.get_facets(&filter)) {
                    (Ok(list), Ok(facets)) => {
                        let _ = self.db.log_audit(
                            "search_skills",
                            list_q.filter.q.as_deref().unwrap_or("*"),
                            None,
                            ms,
                            true,
                            "ok",
                        );
                        McpCallToolResult::json_text(&json!({
                            "skills": list.items,
                            "total": list.total,
                            "facets": {
                                "tags": facets.tags,
                                "categories": facets.categories,
                                "uncategorized_count": facets.uncategorized_count
                            },
                            "freshness": list.freshness
                        }))
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        let _ = self.db.log_audit("search_skills", "*", None, ms, false, &e.to_string());
                        McpCallToolResult::error(e.to_string())
                    }
                }
            }
            "get_skill" => {
                let qname = args
                    .get("qualified_name")
                    .or_else(|| args.get("qualifiedName"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let include_files = args
                    .get("include_files")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let ms = start.elapsed().as_millis() as i64;

                match self.skills.get_skill(qname, true, true) {
                    Ok(Some(detail)) => {
                        let _ = self.db.log_audit(
                            "get_skill",
                            qname,
                            detail.plugin_id.as_deref(),
                            ms,
                            true,
                            "ok",
                        );
                        let mut val = serde_json::to_value(&detail).unwrap_or(Value::Null);
                        if include_files && !detail.files.is_empty() {
                            let mut file_contents = serde_json::Map::new();
                            for f in &detail.files {
                                if let Ok(Some(text)) =
                                    self.skills.read_skill_file(qname, &f.rel_path)
                                {
                                    file_contents.insert(f.rel_path.clone(), json!(text));
                                }
                            }
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert("file_contents".into(), Value::Object(file_contents));
                            }
                        }
                        McpCallToolResult::json_text(&val)
                    }
                    Ok(None) => {
                        let _ = self.db.log_audit("get_skill", qname, None, ms, false, "not found");
                        McpCallToolResult::error(format!("Skill `{qname}` not found"))
                    }
                    Err(e) => {
                        let _ = self.db.log_audit("get_skill", qname, None, ms, false, &e.to_string());
                        McpCallToolResult::error(e.to_string())
                    }
                }
            }
            other => McpCallToolResult::error(format!(
                "Unknown gateway tool `{other}`. Call `search_tools` to discover upstream MCP tools or `call_tool` to execute one."
            )),
        }
    }

    pub fn search_tools(
        &self,
        query: &str,
        plugin_filter: Option<&str>,
        limit: usize,
        include_schema: bool,
    ) -> Result<Value> {
        let enabled = self.enabled_plugin_ids();
        let target_plugins: Vec<String> = match plugin_filter {
            Some(p) => enabled.into_iter().filter(|id| id == p).collect(),
            None => enabled,
        };
        let tools = self.db.list_tools_for_plugins(&target_plugins)?;

        let tag_lists: Vec<Vec<String>> = tools
            .iter()
            .map(|t| vec![t.plugin_id.clone(), t.tool_name.clone()])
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

        let hits = rank_documents(query, &candidates, limit);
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
                    "plugin": rec.plugin_id,
                    "tool_name": rec.tool_name,
                    "description": rec.description,
                    "score": (h.score * 100.0).round() / 100.0,
                });
                if include_schema {
                    obj["input_schema"] = rec.input_schema.clone();
                }
                Some(obj)
            })
            .collect();

        Ok(json!({
            "query": query,
            "count": results.len(),
            "tools": results
        }))
    }

    pub async fn call_discovered_tool(&self, raw_name: &str, arguments: Value) -> McpCallToolResult {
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

        let user_cfg = cfg.plugins.get(&manifest.id).cloned().unwrap_or_default();

        let res: Result<McpCallToolResult> = match &manifest.runtime {
            PluginRuntime::Builtin => call_builtin(&manifest.id, &tool_name, arguments, &user_cfg).await,
            PluginRuntime::Stdio { .. } => match self.get_or_spawn_stdio(&manifest, &user_cfg).await {
                Ok(client) => match client.call_tool(&tool_name, arguments).await {
                    Ok(out) => Ok(out),
                    Err(e) => {
                        if !client.is_alive().await {
                            self.stop_stdio_plugin(&manifest.id).await;
                        }
                        Err(e)
                    }
                },
                Err(e) => Err(e),
            },
            PluginRuntime::RemoteHttp { url, auth_mode } => {
                if matches!(auth_mode, AuthMode::OAuth2 { .. }) {
                    match self.resolve_bearer(&manifest.id, auth_mode).await {
                        Ok(Some(tok)) => {
                            self.http_client
                                .call_tool(url, Some(&tok), &tool_name, arguments)
                                .await
                        }
                        Ok(None) => Ok(McpCallToolResult::error(format!(
                            "Plugin `{}` requires OAuth login. Open Waystone -> Plugins -> `{}` and click \"Sign in with Chrome\".",
                            manifest.id, manifest.name
                        ))),
                        Err(e) => Err(e),
                    }
                } else {
                    let bearer = self.resolve_bearer(&manifest.id, auth_mode).await.unwrap_or(None);
                    self.http_client
                        .call_tool(url, bearer.as_deref(), &tool_name, arguments)
                        .await
                }
            }
        };

        let ms = start.elapsed().as_millis() as i64;
        match res {
            Ok(out) => {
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
                self.plugin_errors
                    .write()
                    .unwrap()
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

    fn resolve_tool_target(&self, raw_name: &str) -> Result<(String, String)> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Missing tool `name`");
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

pub fn gateway_meta_tools() -> Vec<McpToolDef> {
    gateway_meta_tools_for(&[])
}

pub fn gateway_meta_tools_for(enabled: &[PluginManifest]) -> Vec<McpToolDef> {
    let server_summary = if enabled.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = enabled
            .iter()
            .map(|m| format!("{} ({})", m.name, m.id))
            .collect();
        format!(" Currently enabled servers: {}.", items.join(", "))
    };
    let plugin_desc = if enabled.is_empty() {
        "Optional plugin ID filter".to_string()
    } else {
        let ids: Vec<&str> = enabled.iter().map(|m| m.id.as_str()).collect();
        format!("Optional plugin ID filter (enabled: {})", ids.join(", "))
    };

    vec![
        McpToolDef {
            name: "search_tools".into(),
            description: Some(format!(
                "Discover relevant MCP tools across enabled Waystone plugins without loading every schema into context. Returns qualified tool names (`<plugin>__<tool>`) and input schemas.{server_summary}"
            )),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords describing the needed capability (e.g. 'read file', 'timezone', 'github pull request')" },
                    "plugin": { "type": "string", "description": plugin_desc },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Maximum results (default 10)" },
                    "include_schema": { "type": "boolean", "description": "Include JSON input schemas (default true)" }
                },
                "required": ["query"]
            }),
        },
        McpToolDef {
            name: "call_tool".into(),
            description: Some(
                "Execute a discovered MCP tool by its qualified name (`<plugin>__<tool>`) routed through Waystone."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Qualified tool name returned by search_tools (e.g. `time__get_current_time`)" },
                    "arguments": { "type": "object", "description": "Tool arguments matching its input_schema" }
                },
                "required": ["name"]
            }),
        },
        McpToolDef {
            name: "search_skills".into(),
            description: Some(
                "Search available Agent Skills (`SKILL.md` playbooks) with optional tag (OR), category, owner, and sorting (`name` or `usage`)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "category": { "type": "string" },
                    "owner": { "type": "string" },
                    "plugin": { "type": "string" },
                    "sort": { "type": "string", "enum": ["name", "usage"] },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                }
            }),
        },
        McpToolDef {
            name: "get_skill".into(),
            description: Some(
                "Load the full `SKILL.md` playbook and metadata for a qualified skill name (e.g. `waystone/safe-workspace-exploration`)."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "qualified_name": { "type": "string", "description": "Exact qualified skill name (`owner/name`)" },
                    "include_files": { "type": "boolean", "description": "Include contents of bundled scripts/references (default false)" }
                },
                "required": ["qualified_name"]
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn gateway_search_tools_call_tool_and_skill_meta_tools() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.plugins.entry("filesystem".into()).or_default().allowed_dirs =
            vec![dir.path().to_string_lossy().into_owned()];
        std::fs::write(dir.path().join("hello.txt"), "world").unwrap();

        let gw = McpGateway::new(db, cfg, vault).unwrap();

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
        assert!(instructions.contains("Filesystem"));
        assert!(instructions.contains("Time & Timezones"));

        // tools/list returns only the 4 meta-tools with enabled servers reflected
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
        assert_eq!(tools.len(), 4);
        let search_desc = tools[0]["description"].as_str().unwrap();
        assert!(search_desc.contains("filesystem"));
        assert!(search_desc.contains("time"));

        // search_tools discovers time__get_current_time
        let search_res = gw.search_tools("current time timezone", None, 5, true).unwrap();
        assert!(search_res["count"].as_u64().unwrap() >= 1);
        assert_eq!(
            search_res["tools"][0]["qualified_name"].as_str().unwrap(),
            "time__get_current_time"
        );

        // call_tool executes time__get_current_time
        let call_res = gw
            .call_discovered_tool("time__get_current_time", json!({ "timezone": "UTC" }))
            .await;
        assert!(!call_res.is_error);
        assert!(call_res.content[0].text.as_ref().unwrap().contains("UTC"));

        // search_skills + get_skill increments usage
        let skill_call = gw
            .handle_rpc(JsonRpcRequest {
                jsonrpc: "2.0".into(),
                id: Some(json!(2)),
                method: "tools/call".into(),
                params: Some(json!({
                    "name": "get_skill",
                    "arguments": { "qualified_name": "waystone/timezone-scheduling" }
                })),
            })
            .await
            .unwrap();
        let text = skill_call.result.unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(text.contains("waystone/timezone-scheduling"));
        assert_eq!(gw.skills().get_stats().unwrap().total_invocations, 1);
    }
}
