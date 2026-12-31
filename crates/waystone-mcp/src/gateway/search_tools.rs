use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use waystone_core::{
    rank_documents, PluginManifest, SearchCandidate, ToolAnnotations, ToolRecord,
};

use crate::protocol::McpToolDef;
use crate::ts_schema::{render_tool_ts_signature, SchemaFormat};

use super::*;
impl McpGateway {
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
        self.search_tools_with_format_paged(query, plugin_filter, limit, 1, schema_format)
    }

    pub fn search_tools_with_format_paged(
        &self,
        query: &str,
        plugin_filter: Option<&str>,
        limit: usize,
        page: usize,
        schema_format: SchemaFormat,
    ) -> Result<Value> {
        let page = page.max(1);
        let limit = limit.max(1);
        self.metrics
            .search_queries
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
        if query.chars().count() > 512 {
            anyhow::bail!("Invalid argument `query`: exceeds maximum length of 512 characters.");
        }
        let mut plugin_hint: Option<String> = None;
        let target_plugins: Vec<String> = match plugin_filter {
            Some(p) => {
                if p.eq_ignore_ascii_case("waystone") {
                    Vec::new()
                } else {
                    let matched: Vec<String> = enabled
                        .iter()
                        .filter(|id| id.eq_ignore_ascii_case(p))
                        .cloned()
                        .collect();
                    if matched.is_empty() {
                        let enabled_list = if enabled.is_empty() {
                            "(none)".to_string()
                        } else {
                            enabled.join(", ")
                        };
                        if let Some(m) = self.find_manifest_by_name_or_id(p) {
                            if enabled.iter().any(|id| id == &m.id) {
                                anyhow::bail!(
                                    "Unknown plugin ID `{p}`. Did you mean canonical plugin ID `{}` (`{}`)? Enabled plugins: {enabled_list}",
                                    m.id,
                                    m.name
                                );
                            } else {
                                plugin_hint = Some(format!(
                                    "Plugin `{}` (`{}`) is currently disabled. Enabled plugins: {enabled_list}",
                                    m.id,
                                    m.name
                                ));
                            }
                        } else {
                            anyhow::bail!("Unknown plugin `{p}`. Enabled plugins: {enabled_list}");
                        }
                    }
                    matched
                }
            }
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

        let mut hits = rank_documents(query, &candidates, candidates.len().max(1));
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
        let tools_total = hits.len();
        let offset = (page - 1).saturating_mul(limit);
        let page_hits = hits.into_iter().skip(offset).take(limit);
        let by_id: HashMap<&str, &ToolRecord> = tools
            .iter()
            .map(|t| (t.qualified_name.as_str(), t))
            .collect();

        let desc_limit = if schema_format == SchemaFormat::Json {
            2_000
        } else {
            160
        };
        let results: Vec<Value> = page_hits
            .filter_map(|h| {
                let rec = by_id.get(h.id.as_str())?;
                let mut obj = json!({
                    "qualified_name": rec.qualified_name,
                    "description": truncate_description(&rec.description, desc_limit),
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
                let mut item = json!({
                    "plugin_id": pid,
                    "last_error": err
                });
                if item["last_error"].is_null() {
                    item["hint"] = json!(
                        "Enabled plugin has 0 indexed tools and no recorded error yet; verify the upstream server is reachable and refresh tools."
                    );
                }
                item
            })
            .collect();

        let has_more = offset.saturating_add(results.len()) < tools_total;
        let mut payload = json!({
            "query": query,
            "count": results.len(),
            "tools_total": tools_total,
            "page": page,
            "has_more": has_more,
            "tools": results
        });
        if !results.is_empty() {
            payload["call_via"] = json!(
                "Invoke via call_tool({\"name\": \"<qualified_name>\", \"arguments\": {...}}) or call_tool({\"code\": \"...\"}); qualified_name is not a direct top-level MCP tool."
            );
        }
        if !unindexed.is_empty() {
            payload["unindexed_enabled_plugins"] = json!(unindexed);
        }
        if let Some(hint) = plugin_hint {
            payload["hint"] = json!(hint);
        }
        Ok(payload)
    }

}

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


pub(super) fn waystone_builtin_control_tools() -> Vec<ToolRecord> {
    let ts = "builtin".to_string();
    vec![
        ToolRecord {
            qualified_name: "waystone__load_skill".into(),
            plugin_id: "waystone".into(),
            tool_name: "load_skill".into(),
            description: "Load the full `SKILL.md` playbook and optional bundled scripts/references for a catalog skill. Two-step discovery: call `search_tools` with `kind: \"skills\"` first to list loadable `qualified_name` values (the client-side `waystone-gateway` router guide is not in the catalog).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "qualified_name": { "type": "string", "description": "Qualified skill name (`owner/name`) or unambiguous short skill name" },
                    "include_files": { "type": "boolean", "description": "Include contents of bundled scripts/references (default false)" }
                },
                "required": ["qualified_name"],
                "additionalProperties": false
            }),
            annotations: Some(ToolAnnotations {
                read_only_hint: Some(true),
                destructive_hint: Some(false),
                idempotent_hint: Some(true),
                open_world_hint: Some(false),
            }),
            updated_at: ts.clone(),
        },
        ToolRecord {
            qualified_name: "waystone__add_plugin".into(),
            plugin_id: "waystone".into(),
            tool_name: "add_plugin".into(),
            description: "Attach an existing Waystone catalog plugin (`name`/`id`, runs immediately), add a custom stdio/HTTP MCP server (`command` or `url`), or import raw MCP `json` (`{\"mcpServers\": {...}}`).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Catalog plugin ID/name to attach, or display name for a new custom server" },
                    "id": { "type": "string", "description": "Optional explicit plugin ID slug" },
                    "json": {
                        "anyOf": [{ "type": "string" }, { "type": "object" }],
                        "description": "Raw MCP JSON string or object (`{\"mcpServers\": {...}}`)"
                    },
                    "description": { "type": "string", "description": "Short human-readable description for a custom server" },
                    "category": { "type": "string", "description": "Category label for grouping in the Waystone catalog (default \"Custom\")" },
                    "command": { "type": "string", "description": "Stdio executable (mutually exclusive with `url`)" },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Command-line arguments passed to the stdio executable" },
                    "env": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Environment variables map (`KEY: value`) stored encrypted for the server" },
                    "env_keys": { "type": "array", "items": { "type": "string" }, "description": "Environment variable keys required by the server before enabling" },
                    "url": { "type": "string", "description": "Streamable HTTP endpoint URL (mutually exclusive with `command`)" },
                    "auth_mode": { "type": "string", "enum": ["none", "oauth2", "bearer"], "description": "Authentication mode for a remote HTTP server" },
                    "bearer_secret_key": { "type": "string", "description": "Vault secret key name used for Bearer token authentication" },
                    "bearer_token": { "type": "string", "description": "Bearer token value stored encrypted in Waystone's vault" },
                    "attach": { "type": "boolean", "description": "Enable and index the plugin immediately after adding (default true)" }
                },
                "additionalProperties": false
            }),
            annotations: Some(ToolAnnotations {
                read_only_hint: Some(false),
                destructive_hint: Some(false),
                idempotent_hint: Some(false),
                open_world_hint: Some(true),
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
                "required": ["name"],
                "additionalProperties": false
            }),
            annotations: Some(ToolAnnotations {
                read_only_hint: Some(false),
                destructive_hint: Some(false),
                idempotent_hint: Some(false),
                open_world_hint: Some(true),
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
                "Discover enabled MCP tools (compact TypeScript signatures), Agent Skills (`SKILL.md`), and on-demand `waystone__*` plugin/skill tools. Returned `qualified_name` values are not direct top-level MCP tools — pass them to `call_tool(name, arguments)` or `await call(name, args)` in `call_tool` Code Mode.{server_summary}"
            )),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords for the needed tool or skill" },
                    "kind": { "type": "string", "enum": ["all", "tools", "skills"], "default": "all" },
                    "plugin": { "type": "string", "description": "Optional plugin ID filter (or \"waystone\")" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Max results (default 5 tools / 20 skills)" },
                    "page": { "type": "integer", "minimum": 1, "description": "1-based page number for paginated tool or skill results (default 1)" },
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
                "Execute a discovered MCP tool (`name` + `arguments`), load a skill (`name: \"skill:<qualified_name>\"`), or run sandboxed JS Code Mode (`code`) where ALL helpers are async and MUST be `await`ed: `await call(name, args)`, `await search(q, opts)`, `await loadSkill(name)`, `await readResult(id)` (outputs >12KB), `await saveVar(k, v)` (`null` clears), `await getVar(k)`, `await deleteVar(k)`, `await listVars()`, and sync `console.log`. Prefer `code` mode for `list_*`/`search_*` or multi-step filtering."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Qualified tool name (`<plugin>__<tool>`) or `skill:<qualified_name>` (single-call mode)" },
                    "arguments": { "type": "object", "description": "Arguments matching the tool signature" },
                    "code": { "type": "string", "description": "Async JavaScript body for Code Mode (mutually exclusive with `name`). Return a value to send back to the model." },
                    "timeout_ms": { "type": "integer", "minimum": 100, "maximum": 120000, "description": "Optional Code Mode execution timeout in ms (default 15000)" },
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

pub(super) fn truncate_description(desc: &str, max_chars: usize) -> String {
    let normalized: String = desc.split_whitespace().collect::<Vec<_>>().join(" ");
    match normalized.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}...", &normalized[..idx]),
        None => normalized,
    }
}

