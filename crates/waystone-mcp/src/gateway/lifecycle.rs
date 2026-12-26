use anyhow::{Context, Result};
use chrono::Utc;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use waystone_core::{
    AuthMode, PluginManifest, PluginRuntime,
    PluginUserConfig, ToolRecord,
};

use crate::google_chat;
use crate::protocol::McpToolDef;
use crate::transport::http::HttpAuth;
use crate::transport::stdio::StdioClient;

use super::*;
impl McpGateway {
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
            self.plugin_entry_preserving_default(cfg, plugin_id)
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
                let entry = self.plugin_entry_preserving_default(cfg, plugin_id);
                if entry.active_oauth_account.as_deref() == Some(acct.as_str()) {
                    entry.active_oauth_account = remaining.first().cloned();
                }
            });
            self.append_plugin_log(plugin_id, format!("Removed OAuth account `{acct}`"));
            self.notify_plugins_changed();
        }
        Ok(removed)
    }

    pub async fn plugin_states(&self) -> Vec<PluginRuntimeState> {
        let cfg = self.config_snapshot();
        let manifests = self.all_manifests_from_cfg(&cfg);
        let running_ids: Vec<String> = {
            let pool = self.stdio_pool.lock().await;
            pool.keys().cloned().collect()
        };
        let errors = self.read_plugin_errors().clone();
        let tool_counts = self.db.count_tools_by_plugin().unwrap_or_default();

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
                PluginRuntime::Stdio { command, .. } => self.is_runtime_available_cached(command),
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
            let oauth_bundle = if requires_oauth {
                self.vault
                    .get_oauth_token_for(&m.id, active_oauth_account.as_deref())
            } else {
                None
            };
            let oauth_signed_in = oauth_bundle.is_some();
            let oauth_expires_at = oauth_bundle.as_ref().and_then(|b| b.expires_at_unix);
            let oauth_has_refresh_token = oauth_bundle
                .as_ref()
                .is_some_and(|b| b.refresh_token.is_some());
            let oauth_scopes = oauth_bundle.and_then(|b| b.scope);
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
            let indexed_tools = tool_counts.get(&m.id).copied().unwrap_or(0);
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
                oauth_expires_at,
                oauth_has_refresh_token,
                oauth_scopes,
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
                tracing::error!("Tool refresh on enable `{plugin_id}`: {err}");
                self.write_plugin_errors()
                    .insert(plugin_id.to_string(), err.to_string());
            } else {
                self.write_plugin_errors().remove(plugin_id);
            }
        }
        Ok(())
    }

    pub async fn stop_stdio_plugin(&self, plugin_id: &str) {
        let spawn_lock = self.spawn_lock_for(plugin_id).await;
        let _spawn_guard = spawn_lock.lock().await;
        let removed = {
            let mut pool = self.stdio_pool.lock().await;
            pool.remove(plugin_id)
        };
        if let Some(entry) = removed {
            entry.client.shutdown().await;
        }
    }

    pub(super) async fn touch_stdio_last_used(&self, plugin_id: &str, client: &Arc<StdioClient>) {
        let mut pool = self.stdio_pool.lock().await;
        if let Some(entry) = pool.get_mut(plugin_id) {
            if Arc::ptr_eq(&entry.client, client) {
                entry.last_used = Instant::now();
            }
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
                gw.run_idle_reaper_pass().await;
            }
        });
    }

    /// Single reaper pass: evicts dead or idle (and non-busy) stdio processes and retries
    /// any enabled `keep_warm` stdio plugins whose process is down or absent from the pool.
    pub(crate) async fn run_idle_reaper_pass(&self) {
        let cfg = self.config_snapshot();
        let ttl = Duration::from_secs(cfg.idle_timeout_secs.max(30));
        let mut to_stop = Vec::new();
        let mut to_respawn = Vec::new();
        {
            let mut pool = self.stdio_pool.lock().await;
            let ids: Vec<String> = pool.keys().cloned().collect();
            for id in ids {
                let keep_warm = cfg.plugins.get(&id).map(|c| c.keep_warm).unwrap_or(false);
                let enabled = cfg.plugins.get(&id).map(|c| c.enabled).unwrap_or(false);
                if let Some(entry) = pool.get(&id) {
                    let alive = entry.client.is_alive().await;
                    let has_inflight = Arc::strong_count(&entry.client) > 1;
                    let expired = !keep_warm && !has_inflight && entry.last_used.elapsed() >= ttl;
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
            // Also check enabled keep_warm stdio manifests absent from stdio_pool so backoff retries run.
            for m in self.all_manifests_from_cfg(&cfg) {
                if matches!(m.runtime, PluginRuntime::Stdio { .. })
                    && cfg.is_plugin_enabled(&m.id, m.default_enabled)
                    && cfg.plugins.get(&m.id).is_some_and(|c| c.keep_warm)
                    && !pool.contains_key(&m.id)
                    && !to_respawn.contains(&m.id)
                {
                    to_respawn.push(m.id);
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
                let backoff = self.respawn_backoff.read().unwrap_or_else(|e| e.into_inner());
                backoff
                    .get(&id)
                    .map(|b| now >= b.next_retry_at)
                    .unwrap_or(true)
            };
            if !due {
                continue;
            }
            tracing::info!("Respawning keep-warm stdio MCP plugin `{id}`");
            match self.refresh_plugin_tools(&id).await {
                Ok(_) => {
                    self.clear_respawn_backoff(&id);
                }
                Err(err) => {
                    let mut backoff = self.write_backoff();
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
                let res = client.list_tools().await;
                self.touch_stdio_last_used(&manifest.id, &client).await;
                res?
            }
            PluginRuntime::RemoteHttp { url, auth_mode } => {
                let auth = self.resolve_http_auth(&manifest.id, auth_mode).await?;
                let lang = self.accept_language();
                let allow_private = self.config_snapshot().allow_private_remote_mcp;
                self.with_oauth_retry(&manifest.id, url, auth_mode, auth.as_ref(), |a| {
                    let http_client = &self.http_client;
                    async move {
                        http_client
                            .list_tools_with_options(url, a.as_ref(), Some(lang), allow_private)
                            .await
                    }
                })
                .await?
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
                annotations: t
                    .annotations
                    .and_then(|v| serde_json::from_value(v).ok()),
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

    pub(super) async fn resolve_http_auth(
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

    pub(super) async fn get_or_spawn_stdio(
        &self,
        manifest: &PluginManifest,
        user_cfg: &PluginUserConfig,
    ) -> Result<Arc<StdioClient>> {
        let spawn_lock = self.spawn_lock_for(&manifest.id).await;
        let _spawn_guard = spawn_lock.lock().await;

        if !self
            .config_snapshot()
            .is_plugin_enabled(&manifest.id, manifest.default_enabled)
        {
            anyhow::bail!("Plugin `{}` is disabled", manifest.id);
        }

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

        // Re-check enabled state before inserting into the pool so a concurrent disable
        // cannot leak a freshly spawned child process.
        if !self
            .config_snapshot()
            .is_plugin_enabled(&manifest.id, manifest.default_enabled)
        {
            client.shutdown().await;
            anyhow::bail!("Plugin `{}` was disabled during startup", manifest.id);
        }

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
}

