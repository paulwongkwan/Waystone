use anyhow::Result;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;
use waystone_core::{
    is_zh_hk, AuthMode, Database, PluginManifest, PluginRuntime,
    PluginUserConfig, ToolAnnotations, ToolRecord,
};
use waystone_skills::SkillResolution;

use crate::code_mode::CodeExecLimits;
use crate::google_chat;
use crate::protocol::{
    JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef,
};
use crate::transport::http::ElicitationPolicy;
use crate::ts_schema::SchemaFormat;

use super::*;
use crate::gateway::schema_validate::validate_arguments_against_schema;
use crate::gateway::search_tools::waystone_builtin_control_tools;
use crate::gateway::skills_rpc::strip_frontmatter_body;
impl McpGateway {
    pub async fn handle_rpc(&self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        self.handle_rpc_in_session("default", req).await
    }

    pub async fn handle_rpc_in_session(
        &self,
        session_id: &str,
        req: JsonRpcRequest,
    ) -> Option<JsonRpcResponse> {
        self.metrics
            .rpc_requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Notifications have no id (missing id field) and expect no JSON-RPC response.
        // Note: an explicit `"id": null` is deserialized as `Some(Value::Null)` and IS a request.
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

        if req.method == "notifications/cancelled" {
            if let Some(req_id_val) = req.params.as_ref().and_then(|p| p.get("requestId")) {
                let key = (session_id.to_string(), req_id_val.to_string());
                let guard = self.inflight_cancels.lock().await;
                if let Some(flag) = guard.get(&key) {
                    flag.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            return None;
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
            "tools/list" => {
                if let Some(p) = req.params.as_ref().filter(|v| !v.is_null()) {
                    if !p.is_object() {
                        if is_notification {
                            return None;
                        }
                        return Some(JsonRpcResponse::err(
                            id,
                            -32602,
                            "Invalid params: expected JSON object for `tools/list`",
                        ));
                    }
                }
                Ok(json!({ "tools": gateway_meta_tools_for(&self.enabled_manifests()) }))
            }
            "tools/call" => {
                let params = req.params.unwrap_or(Value::Null);
                let Some(params_obj) = params.as_object() else {
                    if is_notification {
                        return None;
                    }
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
                    if is_notification {
                        return None;
                    }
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
                let call_res = self
                    .handle_meta_tool_call_in_session(session_id, id.as_ref(), name, args)
                    .await;
                Ok(serde_json::to_value(call_res).unwrap_or(Value::Null))
            }
            "prompts/list" => {
                if let Some(p) = req.params.as_ref().filter(|v| !v.is_null()) {
                    if !p.is_object() {
                        if is_notification {
                            return None;
                        }
                        return Some(JsonRpcResponse::err(
                            id,
                            -32602,
                            "Invalid params: expected JSON object for `prompts/list`",
                        ));
                    }
                }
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
                if let Some(p) = req.params.as_ref().filter(|v| !v.is_null()) {
                    if !p.is_object() {
                        if is_notification {
                            return None;
                        }
                        return Some(JsonRpcResponse::err(
                            id,
                            -32602,
                            "Invalid params: expected JSON object for `prompts/get`",
                        ));
                    }
                }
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
                if let Some(p) = req.params.as_ref().filter(|v| !v.is_null()) {
                    if !p.is_object() {
                        if is_notification {
                            return None;
                        }
                        return Some(JsonRpcResponse::err(
                            id,
                            -32602,
                            "Invalid params: expected JSON object for `skills/list`",
                        ));
                    }
                }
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
                if let Some(p) = req.params.as_ref().filter(|v| !v.is_null()) {
                    if !p.is_object() {
                        if is_notification {
                            return None;
                        }
                        return Some(JsonRpcResponse::err(
                            id,
                            -32602,
                            "Invalid params: expected JSON object for `skills/get`",
                        ));
                    }
                }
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
            "logging/setLevel" => {
                if let Some(level) = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("level"))
                    .and_then(|v| v.as_str())
                {
                    if let Ok(mut guard) = self.log_level.write() {
                        *guard = level.to_string();
                    }
                }
                Ok(json!({}))
            }
            "resources/templates/list" => {
                if let Some(p) = req.params.as_ref().filter(|v| !v.is_null()) {
                    if !p.is_object() {
                        if is_notification {
                            return None;
                        }
                        return Some(JsonRpcResponse::err(
                            id,
                            -32602,
                            "Invalid params: expected JSON object for `resources/templates/list`",
                        ));
                    }
                }
                Ok(json!({
                    "resourceTemplates": [{
                        "uriTemplate": "skill://{qualified_name}/{rel_path}",
                        "name": "Skill Resource",
                        "description": "Read a Waystone skill markdown file or bundled resource",
                        "mimeType": "text/markdown"
                    }]
                }))
            }
            "resources/list" => {
                if let Some(p) = req.params.as_ref().filter(|v| !v.is_null()) {
                    if !p.is_object() {
                        if is_notification {
                            return None;
                        }
                        return Some(JsonRpcResponse::err(
                            id,
                            -32602,
                            "Invalid params: expected JSON object for `resources/list`",
                        ));
                    }
                }
                let offset = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("cursor"))
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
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
                const PAGE_SIZE: usize = 100;
                let total = resources.len();
                let page: Vec<Value> = resources.into_iter().skip(offset).take(PAGE_SIZE).collect();
                let next_offset = offset + page.len();
                let mut out = json!({ "resources": page });
                if next_offset < total {
                    out.as_object_mut()
                        .unwrap()
                        .insert("nextCursor".into(), json!(next_offset.to_string()));
                }
                Ok(out)
            }
            "resources/read" => {
                let Some(params_obj) = req.params.as_ref().and_then(|v| v.as_object()) else {
                    if is_notification {
                        return None;
                    }
                    return Some(JsonRpcResponse::err(
                        id,
                        -32602,
                        "Invalid params: expected JSON object with `uri` for `resources/read`",
                    ));
                };
                let uri = params_obj
                    .get("uri")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match self.read_skill_resource_uri(uri) {
                    Ok(v) => Ok(v),
                    Err(err) => {
                        if is_notification {
                            return None;
                        }
                        let msg = err.to_string();
                        let code = if msg.starts_with("Skill resource not found") {
                            -32002
                        } else {
                            -32603
                        };
                        return Some(JsonRpcResponse::err(id, code, msg));
                    }
                }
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

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn handle_meta_tool_call(&self, name: &str, args: Value) -> McpCallToolResult {
        self.handle_meta_tool_call_in_session("default", None, name, args)
            .await
    }

    async fn handle_meta_tool_call_in_session(
        &self,
        session_id: &str,
        req_id: Option<&Value>,
        name: &str,
        args: Value,
    ) -> McpCallToolResult {
        let start = Instant::now();
        match name {
            "search_tools" => {
                let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                if query.chars().count() > 512 {
                    return McpCallToolResult::error(
                        "Invalid argument `query`: exceeds maximum length of 512 characters.",
                    );
                }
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
                    self.metrics
                        .search_queries
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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

                let tool_page = match args.get("page").filter(|v| !v.is_null()) {
                    None => 1usize,
                    Some(v) => {
                        let Some(n) = v.as_i64() else {
                            return McpCallToolResult::error(
                                "Invalid argument `page`: expected integer >= 1",
                            );
                        };
                        if n < 1 {
                            return McpCallToolResult::error(
                                "Invalid argument `page`: must be >= 1",
                            );
                        }
                        n as usize
                    }
                };
                let tool_limit = parsed_limit.unwrap_or(5);
                if kind == "tools" {
                    let res = self.search_tools_with_format_paged(
                        query,
                        plugin_filter,
                        tool_limit,
                        tool_page,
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
                    match self.search_tools_with_format_paged(
                        query,
                        plugin_filter,
                        tool_limit,
                        tool_page,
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
                    self.metrics
                        .search_queries
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    json!({
                        "query": query,
                        "count": 0,
                        "tools": []
                    })
                } else {
                    let err = match self
                        .search_tools_with_format(query, plugin_filter, tool_limit, schema_format)
                    {
                        Ok(_) => anyhow::anyhow!("Unexpected tool search state"),
                        Err(e) => e,
                    };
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
                let tool_name = args
                    .get("name")
                    .or_else(|| args.get("tool"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if let Some(code_val) = args.get("code").filter(|v| !v.is_null()) {
                    if !tool_name.trim().is_empty() {
                        return McpCallToolResult::error(
                            "Provide either `name` (single-call mode) or `code` (Code Mode), not both.",
                        );
                    }
                    let Some(code) = code_val
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return McpCallToolResult::error("`code` must be a non-empty string.");
                    };
                    let mut limits = CodeExecLimits::default();
                    if let Some(tval) = args.get("timeout_ms").filter(|v| !v.is_null()) {
                        let Some(ms) = tval.as_u64().filter(|&n| (100..=120_000).contains(&n)) else {
                            return McpCallToolResult::error(
                                "Invalid argument `timeout_ms`: expected integer between 100 and 120000.",
                            );
                        };
                        limits.timeout = std::time::Duration::from_millis(ms);
                    }
                    let cancel_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let cancel_key = req_id.map(|v| (session_id.to_string(), v.to_string()));
                    if let Some(ref k) = cancel_key {
                        self.inflight_cancels
                            .lock()
                            .await
                            .insert(k.clone(), Arc::clone(&cancel_flag));
                    }
                    let out = self
                        .execute_code_in_session(session_id, code, limits, Some(cancel_flag))
                        .await;
                    if let Some(ref k) = cancel_key {
                        self.inflight_cancels.lock().await.remove(k);
                    }
                    return out;
                }
                if tool_name.trim().is_empty() {
                    return McpCallToolResult::error(
                        "Missing `name` or `code` for `call_tool` (provide a discovered tool `name` or JavaScript `code`).",
                    );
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
                    self.scratchpad
                        .guard_single_call_result_for_session(session_id, tool_name, out)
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
            other => {
                let msg = if other.contains("__") || other.contains(':') || other.starts_with("skill:") {
                    format!(
                        "Unknown top-level MCP tool `{other}`. Waystone only registers `search_tools` and `call_tool` directly — invoke discovered tools through `call_tool` with `{{\"name\": \"{other}\", \"arguments\": {{...}}}}` (or `await call(\"{other}\", {{...}})` in `call_tool` Code Mode)."
                    )
                } else {
                    format!(
                        "Unknown gateway tool `{other}`. Waystone only exposes `search_tools` and `call_tool` directly. Call `search_tools` to discover tools, then pass `qualified_name` to `call_tool` with `{{\"name\": \"<qualified_name>\", \"arguments\": {{...}}}}`."
                    )
                };
                McpCallToolResult::error(msg)
            }
        }
    }

    fn format_available_skills_hint(&self) -> String {
        let items = self.list_active_skills_for_rpc().items;
        if items.is_empty() {
            return "No catalog skills are currently enabled. Call `search_tools` with `kind: \"skills\"` to check available skills.".into();
        }
        const MAX_LISTED: usize = 25;
        let names: Vec<&str> = items
            .iter()
            .take(MAX_LISTED)
            .map(|s| s.qualified_name.as_str())
            .collect();
        let mut list = names.join(", ");
        if items.len() > MAX_LISTED {
            list.push_str(&format!(", +{} more", items.len() - MAX_LISTED));
        }
        format!(
            "Available catalog skills: {list}. Call `search_tools` with `kind: \"skills\"` to browse skills, then pass `qualified_name` to `call_tool(name: \"skill:<qualified_name>\")` or `waystone__load_skill`."
        )
    }

    pub(crate) fn execute_load_skill(
        &self,
        raw_qname: &str,
        include_files: bool,
    ) -> McpCallToolResult {
        let start = Instant::now();
        let ms = || start.elapsed().as_millis() as i64;
        let trimmed = raw_qname.trim();
        if trimmed.is_empty() || trimmed == "*" {
            let _ = self
                .db
                .log_audit("load_skill", raw_qname, None, ms(), false, "missing qualified_name");
            return McpCallToolResult::error(format!(
                "Missing `qualified_name`. {}",
                self.format_available_skills_hint()
            ));
        }
        match self.skills.resolve_qualified_name(trimmed) {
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
                            .log_audit("load_skill", trimmed, None, ms(), false, "not found");
                        let msg = if trimmed.eq_ignore_ascii_case("waystone-gateway") {
                            format!(
                                "Skill `waystone-gateway` is not in the catalog — it is the client-side router guide injected into your agent's local skills directory, not an indexed Waystone skill. {}",
                                self.format_available_skills_hint()
                            )
                        } else {
                            format!(
                                "Skill `{raw_qname}` not found. {}",
                                self.format_available_skills_hint()
                            )
                        };
                        McpCallToolResult::error(msg)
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
                    .log_audit("load_skill", trimmed, None, ms(), false, "not found");
                let msg = if trimmed.eq_ignore_ascii_case("waystone-gateway") {
                    format!(
                        "Skill `waystone-gateway` is not in the catalog — it is the client-side router guide injected into your agent's local skills directory, not an indexed Waystone skill. {}",
                        self.format_available_skills_hint()
                    )
                } else {
                    format!(
                        "Skill `{raw_qname}` not found. {}",
                        self.format_available_skills_hint()
                    )
                };
                McpCallToolResult::error(msg)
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

    /// Runs synchronous pre-flight validation (tool resolution, enabled check, block check, and
    /// JSON Schema validation) without dispatching to upstream servers. Used by Code Mode so
    /// schema-invalid or blocked calls do not consume mutating-tool-call quotas.
    pub(crate) fn preflight_validate_tool_call(
        &self,
        raw_name: &str,
        arguments: &Value,
    ) -> std::result::Result<(), String> {
        let trimmed = raw_name.trim();
        if trimmed.starts_with("skill:") {
            return Ok(());
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "waystone__load_skill" | "waystone:load_skill" => {
                if let Some(def) = waystone_builtin_control_tools()
                    .into_iter()
                    .find(|t| t.qualified_name == "waystone__load_skill")
                {
                    validate_arguments_against_schema(&def.input_schema, arguments)
                        .map_err(|err| format!("Invalid arguments for `waystone__load_skill`: {err}"))?;
                }
                return Ok(());
            }
            "waystone__add_plugin"
            | "waystone:add_plugin"
            | "waystone__add_tool"
            | "waystone:add_tool"
            | "waystone__remove_plugin"
            | "waystone:remove_plugin"
            | "waystone__remove_tool"
            | "waystone:remove_tool" => return Ok(()),
            _ => {}
        }

        let (plugin_id, tool_name) = self
            .resolve_tool_target(raw_name)
            .map_err(|e| e.to_string())?;
        let cfg = self.config_snapshot();
        let Some(manifest) = self
            .all_manifests_from_cfg(&cfg)
            .into_iter()
            .find(|m| m.id == plugin_id)
        else {
            return Err(format!("Plugin `{plugin_id}` not found"));
        };
        if !cfg.is_plugin_enabled(&manifest.id, manifest.default_enabled) {
            return Err(format!(
                "Plugin `{}` is currently disabled in Waystone. Enable it in the Plugins tab first.",
                manifest.id
            ));
        }
        if let Some(reason) = self.is_tool_blocked(&manifest.id, &tool_name) {
            return Err(reason);
        }
        if let Some(rec) = self
            .db
            .get_tool_by_qualified_name(&format!("{plugin_id}__{tool_name}"))
            .ok()
            .flatten()
        {
            if let Err(err) = validate_arguments_against_schema(&rec.input_schema, arguments) {
                return Err(format!(
                    "Invalid arguments for `{plugin_id}__{tool_name}`: {err}"
                ));
            }
        }
        Ok(())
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
                if let Some(def) = waystone_builtin_control_tools()
                    .into_iter()
                    .find(|t| t.qualified_name == "waystone__load_skill")
                {
                    if let Err(err) = validate_arguments_against_schema(&def.input_schema, &arguments) {
                        return McpCallToolResult::error(format!(
                            "Invalid arguments for `waystone__load_skill`: {err}"
                        ));
                    }
                }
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
                if let Some(def) = waystone_builtin_control_tools()
                    .into_iter()
                    .find(|t| t.qualified_name == "waystone__add_plugin")
                {
                    if let Err(err) = validate_arguments_against_schema(&def.input_schema, &arguments) {
                        return McpCallToolResult::error(format!(
                            "Invalid arguments for `waystone__add_plugin`: {err}"
                        ));
                    }
                }
                return self.execute_add_tool(arguments).await;
            }
            "waystone__remove_plugin"
            | "waystone:remove_plugin"
            | "waystone__remove_tool"
            | "waystone:remove_tool" => {
                if let Some(def) = waystone_builtin_control_tools()
                    .into_iter()
                    .find(|t| t.qualified_name == "waystone__remove_plugin")
                {
                    if let Err(err) = validate_arguments_against_schema(&def.input_schema, &arguments) {
                        return McpCallToolResult::error(format!(
                            "Invalid arguments for `waystone__remove_plugin`: {err}"
                        ));
                    }
                }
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

        let tool_rec = self
            .db
            .get_tool_by_qualified_name(&format!("{plugin_id}__{tool_name}"))
            .ok()
            .flatten();
        if let Some(ref rec) = tool_rec {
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

        let user_cfg = cfg.plugins.get(&manifest.id).cloned().unwrap_or_default();
        let annotations = tool_rec.as_ref().and_then(|r| r.annotations.as_ref());
        let explicit_approval = user_cfg
            .require_approval_tools
            .iter()
            .any(|t| t == &tool_name || t == &format!("{plugin_id}__{tool_name}"));
        let needs_approval = explicit_approval
            || (cfg.require_mutating_tool_approval
                && crate::gateway::safety::is_tool_mutating_with_annotations(
                    &tool_name,
                    annotations,
                    false,
                ));
        if needs_approval {
            let preview = serde_json::to_string(&arguments).unwrap_or_default();
            let blocked_reason = match self
                .approval
                .request_approval(&manifest.id, &tool_name, preview)
                .await
            {
                Ok(ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession) => None,
                Ok(ApprovalDecision::Deny) => Some(format!(
                    "User denied execution of `{plugin_id}__{tool_name}`."
                )),
                Err(reason) => Some(reason),
            };
            if let Some(reason) = blocked_reason {
                let ms = start.elapsed().as_millis() as i64;
                self.metrics.record_call(false);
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
        }

        let res = self
            .invoke_plugin_tool_with_annotations(
                &manifest,
                &user_cfg,
                &tool_name,
                arguments,
                annotations,
            )
            .await;

        let ms = start.elapsed().as_millis() as i64;
        let ok_metric = res
            .as_ref()
            .map(|r| !r.is_error)
            .unwrap_or(false);
        self.metrics.record_call(ok_metric);
        match res {
            Ok(out) => {
                let err_summary = if out.is_error {
                    summarize_tool_error(&out)
                } else {
                    "ok".to_string()
                };
                self.append_plugin_log(
                    &plugin_id,
                    format!(
                        "tools/call `{tool_name}` {} ({ms}ms)",
                        if out.is_error {
                            format!("returned error: {err_summary}")
                        } else {
                            "ok".to_string()
                        }
                    ),
                );
                let _ = self.db.log_audit(
                    "call_tool",
                    &format!("{plugin_id}__{tool_name}"),
                    Some(&plugin_id),
                    ms,
                    !out.is_error,
                    &err_summary,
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
                let err_summary = if out.is_error {
                    summarize_tool_error(&out)
                } else {
                    "ok".to_string()
                };
                self.append_plugin_log(
                    plugin_id,
                    format!(
                        "playground `{tool_name}` {} ({ms}ms)",
                        if out.is_error {
                            format!("returned error: {err_summary}")
                        } else {
                            "ok".to_string()
                        }
                    ),
                );
                let _ = self.db.log_audit(
                    "playground",
                    &format!("{plugin_id}__{tool_name}"),
                    Some(plugin_id),
                    ms,
                    !out.is_error,
                    &err_summary,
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

    pub(super) fn builtin_tools_for(&self, plugin_id: &str) -> Vec<McpToolDef> {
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

    pub(super) fn accept_language(&self) -> &'static str {
        if is_zh_hk(&self.config_snapshot().language) {
            "zh-HK, zh;q=0.9, en;q=0.8"
        } else {
            "en-US, en;q=0.9"
        }
    }

    pub(crate) async fn invoke_plugin_tool(
        &self,
        manifest: &PluginManifest,
        user_cfg: &PluginUserConfig,
        tool_name: &str,
        arguments: Value,
    ) -> Result<McpCallToolResult> {
        self.invoke_plugin_tool_with_annotations(manifest, user_cfg, tool_name, arguments, None)
            .await
    }

    #[tracing::instrument(
        name = "gateway.invoke_plugin_tool",
        skip_all,
        fields(plugin_id = %manifest.id, tool = %tool_name)
    )]
    async fn invoke_plugin_tool_with_annotations(
        &self,
        manifest: &PluginManifest,
        user_cfg: &PluginUserConfig,
        tool_name: &str,
        arguments: Value,
        annotations: Option<&ToolAnnotations>,
    ) -> Result<McpCallToolResult> {
        if let Err(msg) = self.check_plugin_rate_limit(&manifest.id, user_cfg.rate_limit_per_min) {
            return Ok(McpCallToolResult::error(msg));
        }

        let is_read_only = !crate::gateway::safety::is_tool_mutating_with_annotations(
            tool_name,
            annotations,
            true,
        );
        let cacheable =
            user_cfg.enable_read_cache && is_read_only && manifest.id != waystone_desktop::PLUGIN_ID;
        if cacheable {
            if let Some(cached) = self.read_cache_get(&manifest.id, tool_name, &arguments).await {
                return Ok(cached);
            }
        }

        let _permit = self
            .acquire_plugin_permit(&manifest.id, user_cfg.max_concurrency)
            .await;

        let allow_private = self.config_snapshot().allow_private_remote_mcp;
        let out = self
            .invoke_plugin_tool_raw(
                manifest,
                user_cfg,
                tool_name,
                arguments.clone(),
                is_read_only,
                allow_private,
            )
            .await?;

        if cacheable && !out.is_error {
            self.read_cache_put(&manifest.id, tool_name, &arguments, out.clone())
                .await;
        }
        Ok(out)
    }

    async fn invoke_plugin_tool_raw(
        &self,
        manifest: &PluginManifest,
        user_cfg: &PluginUserConfig,
        tool_name: &str,
        arguments: Value,
        is_read_only: bool,
        allow_private: bool,
    ) -> Result<McpCallToolResult> {
        match &manifest.runtime {
            PluginRuntime::Builtin => {
                if manifest.id == waystone_desktop::PLUGIN_ID {
                    if tool_name == "get_action_log" {
                        let limit = arguments
                            .get("limit")
                            .and_then(|v| v.as_u64())
                            .map(|n| n.clamp(1, 200) as usize)
                            .unwrap_or(50);
                        let plugin_filter = arguments
                            .get("plugin")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let fetch_limit = if plugin_filter.is_some() { 200 } else { limit };
                        let rows = self.db.recent_audit_logs(fetch_limit).unwrap_or_default();
                        let entries: Vec<Value> = rows
                            .into_iter()
                            .filter(|r| match plugin_filter {
                                Some(p) => r
                                    .plugin_id
                                    .as_deref()
                                    .is_some_and(|pid| pid.eq_ignore_ascii_case(p)),
                                None => true,
                            })
                            .take(limit)
                            .map(|r| {
                                json!({
                                    "id": r.id,
                                    "timestamp": r.ts,
                                    "kind": r.kind,
                                    "tool": r.target,
                                    "plugin_id": r.plugin_id,
                                    "duration_ms": r.duration_ms,
                                    "ok": r.ok,
                                    "status": r.message,
                                })
                            })
                            .collect();
                        let desktop_trace = waystone_desktop::tools::trace::recent_traces(limit);
                        return Ok(McpCallToolResult::json_text(&json!({
                            "count": entries.len(),
                            "entries": entries,
                            "desktop_trace": desktop_trace,
                        })));
                    }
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
                let call_res = client.call_tool(tool_name, arguments.clone()).await;
                self.touch_stdio_last_used(&manifest.id, &client).await;
                match call_res {
                    Ok(out) => {
                        self.clear_respawn_backoff(&manifest.id);
                        Ok(out)
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let is_timeout = msg.contains("Timed out");
                        let pre_send_dead = msg.contains("stdio write failed")
                            || msg.contains("stdio client is closed")
                            || msg.contains("stdio stdin closed");
                        let process_dead = !client.is_alive().await;
                        if process_dead {
                            self.stop_stdio_plugin(&manifest.id).await;
                        }
                        // Only retry mutating tools when failure happened strictly before transmission;
                        // read-only tools may also retry once if the process exited before replying.
                        let safe_to_retry =
                            pre_send_dead || (is_read_only && !is_timeout && process_dead);
                        if safe_to_retry {
                            self.append_plugin_log(
                                &manifest.id,
                                format!("Stdio process exited before handling `{tool_name}`; respawning once"),
                            );
                            let fresh = self.get_or_spawn_stdio(manifest, user_cfg).await?;
                            let retry_res = fresh.call_tool(tool_name, arguments).await;
                            self.touch_stdio_last_used(&manifest.id, &fresh).await;
                            match retry_res {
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
                    let args_ref = &arguments;
                    let http = self.http_client.http();
                    return self
                        .with_oauth_retry(&manifest.id, url, auth_mode, auth.as_ref(), |eff_auth| {
                            let base = base.clone();
                            async move {
                                google_chat::execute(http, &base, eff_auth.as_ref(), tool_name, args_ref)
                                    .await
                            }
                        })
                        .await;
                }
                let accept_lang = self.accept_language();
                let elicitation_policy = if user_cfg.auto_allow_elicitation_always {
                    ElicitationPolicy::AllowAlways
                } else if user_cfg.auto_allow_elicitation {
                    ElicitationPolicy::AllowOnce
                } else {
                    ElicitationPolicy::Deny
                };
                self.with_oauth_retry(&manifest.id, url, auth_mode, auth.as_ref(), |eff_auth| {
                    let args_clone = arguments.clone();
                    async move {
                        self.http_client
                            .call_tool_with_options(
                                url,
                                eff_auth.as_ref(),
                                tool_name,
                                args_clone,
                                Some(accept_lang),
                                elicitation_policy,
                                is_read_only,
                                allow_private,
                            )
                            .await
                    }
                })
                .await
            }
        }
    }

    pub(crate) fn resolve_tool_target(&self, raw_name: &str) -> Result<(String, String)> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Missing `name` or `code` for `call_tool`");
        }
        if matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "search_tools" | "call_tool"
        ) {
            anyhow::bail!(
                "`{trimmed}` is a top-level MCP tool — invoke it directly via `tools/call` (or `await search(...)` / `await call(...)` in Code Mode), not nested inside `call_tool`."
            );
        }
        if trimmed.starts_with("skill:") {
            return Ok(("waystone".to_string(), "load_skill".to_string()));
        }
        if let Some((p, t)) = trimmed.split_once("__") {
            if p.is_empty() || t.is_empty() {
                anyhow::bail!(
                    "Invalid qualified tool name `{trimmed}`: expected `<plugin>__<tool>`"
                );
            }
            return Ok((p.to_string(), t.to_string()));
        }
        if let Some((p, t)) = trimmed.split_once(':') {
            if p.is_empty() || t.is_empty() {
                anyhow::bail!(
                    "Invalid qualified tool name `{trimmed}`: expected `<plugin>:<tool>`"
                );
            }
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

/// Extracts a concise, single-line error description from an `McpCallToolResult`
/// so `audit_logs` and `logs/error.log` record the actual error text instead of generic `"tool error"`.
pub(crate) fn summarize_tool_error(out: &McpCallToolResult) -> String {
    const MAX_CHARS: usize = 500;
    for block in &out.content {
        if let Some(raw) = block.text.as_deref() {
            let collapsed: String = raw
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !collapsed.is_empty() {
                let count = collapsed.chars().count();
                if count <= MAX_CHARS {
                    return collapsed;
                }
                let mut truncated: String = collapsed.chars().take(MAX_CHARS).collect();
                truncated.push('…');
                return truncated;
            }
        }
    }
    "tool error".to_string()
}

#[cfg(test)]
mod error_summary_tests {
    use super::*;
    use crate::protocol::McpContent;

    #[test]
    fn summarize_tool_error_extracts_text_collapses_newlines_truncates_utf8_and_falls_back() {
        let empty = McpCallToolResult {
            content: vec![],
            is_error: true,
            extra: serde_json::Map::new(),
        };
        assert_eq!(summarize_tool_error(&empty), "tool error");

        let real = McpCallToolResult::error("[AppNotFound]\nNo window matched `foo`\r\nTry again.");
        assert_eq!(
            summarize_tool_error(&real),
            "[AppNotFound] No window matched `foo` Try again."
        );

        let long_utf8 = McpCallToolResult {
            content: vec![McpContent::text("錯誤🚀".repeat(300))],
            is_error: true,
            extra: serde_json::Map::new(),
        };
        let s = summarize_tool_error(&long_utf8);
        assert!(s.ends_with('…'));
        assert!(s.chars().count() <= 501);
    }
}

