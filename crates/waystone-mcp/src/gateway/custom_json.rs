use anyhow::{Context, Result};
use serde_json::{json, Value};
use waystone_core::{
    AuthMode, PluginManifest, PluginRuntime,
};


use super::*;
impl McpGateway {
    pub async fn add_custom_plugin(
        &self,
        manifest: PluginManifest,
        attach: bool,
        secrets: Vec<(String, String)>,
    ) -> Result<Value> {
        self.add_custom_plugin_with_policy(manifest, attach, secrets, false)
            .await
    }

    pub async fn add_custom_plugin_with_policy(
        &self,
        manifest: PluginManifest,
        attach: bool,
        secrets: Vec<(String, String)>,
        allow_private_urls: bool,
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
                let cfg = self.config_snapshot();
                validate_remote_mcp_url(url, allow_private_urls || cfg.allow_private_remote_mcp)?;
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
            self.stdio_spawn_locks.lock().await.remove(&manifest.id);
            self.plugin_sems.lock().await.remove(&manifest.id);
            self.oauth.prune_plugin(&manifest.id).await;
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
        self.add_custom_plugins_from_json_with_policy(
            raw_json,
            fallback_id,
            fallback_name,
            attach,
            false,
        )
        .await
    }

    pub async fn add_custom_plugins_from_json_with_policy(
        &self,
        raw_json: &str,
        fallback_id: Option<&str>,
        fallback_name: Option<&str>,
        attach: bool,
        allow_private_urls: bool,
    ) -> Result<Value> {
        let entries = parse_custom_mcp_json(raw_json, fallback_id, fallback_name)?;
        let mut added = Vec::new();
        let mut errors = Vec::new();

        for (manifest, secrets) in entries {
            let pid = manifest.id.clone();
            match self
                .add_custom_plugin_with_policy(manifest, attach, secrets, allow_private_urls)
                .await
            {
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

    pub(super) async fn handle_add_tool(&self, args: Value) -> Result<Value> {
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
                self.ensure_agent_custom_plugin_allowed("json-import", &raw_str)
                    .await?;
                return self
                    .add_custom_plugins_from_json(&raw_str, explicit_id, fallback_name, attach)
                    .await;
            }
        }

        let name = fallback_name.or(explicit_id).unwrap_or("");
        if name.is_empty() {
            anyhow::bail!("`name` (or `json`) is required for `waystone__add_plugin`");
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
        self.ensure_agent_custom_plugin_allowed(
            name,
            &serde_json::to_string(&args).unwrap_or_default(),
        )
        .await?;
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
            .unwrap_or("Custom MCP server added via waystone__add_plugin")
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
        } else if let Some(u) = url {
            let endpoint = u.to_string();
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
        } else {
            anyhow::bail!("Provide either `command` (stdio) or `url` (remote HTTP).");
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

    pub(super) async fn handle_remove_tool(&self, args: Value) -> Result<Value> {
        let name = args
            .get("name")
            .or_else(|| args.get("id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() {
            anyhow::bail!("`name` is required for `waystone__remove_plugin`");
        }
        let delete_custom = args
            .get("delete_custom")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        self.detach_or_remove_plugin(name, delete_custom).await
    }

    async fn ensure_agent_custom_plugin_allowed(&self, label: &str, preview: &str) -> Result<()> {
        if self.read_config().allow_agent_custom_plugins {
            return Ok(());
        }
        if self.approval.has_ui_subscriber() {
            let timeout_secs = std::env::var("WAYSTONE_APPROVAL_TIMEOUT_SECS")
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|n| n.clamp(5, 300))
                .unwrap_or(25);
            let decision = self
                .approval
                .request_approval_with_timeout(
                    "waystone",
                    &format!("add_plugin:{label}"),
                    preview.chars().take(400).collect(),
                    std::time::Duration::from_secs(timeout_secs),
                )
                .await
                .map_err(|e| {
                    anyhow::anyhow!(
                        "{e} Approve in the Waystone GUI modal or enable `allow_agent_custom_plugins` in Settings."
                    )
                })?;
            if matches!(
                decision,
                ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession
            ) {
                return Ok(());
            }
            anyhow::bail!("User denied custom MCP plugin registration for `{label}`.");
        }
        anyhow::bail!(
            "Agent-initiated custom MCP plugin registration is disabled by default. Enable `allow_agent_custom_plugins` in Settings or add the plugin through the Waystone UI."
        )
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

pub(super) fn slugify_plugin_id(raw: &str) -> String {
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
            let entry_obj = entry_val
                .as_object()
                .with_context(|| format!("Server entry `{k}` must be a JSON object"))?;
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

pub(super) fn toggle_vec_item(list: &mut Vec<String>, item: &str, present: bool) {
    if present {
        if !list.iter().any(|s| s == item) {
            list.push(item.to_string());
        }
    } else {
        list.retain(|s| s != item);
    }
}

