use super::*;
#[allow(clippy::module_inception)]
mod tests {
    use super::*;
    use crate::protocol::JsonRpcRequest;
    use crate::CodeExecLimits;
    use serde_json::json;
    use waystone_core::{AuthMode, PluginUserConfig};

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
                command: if cfg!(windows) { "python" } else { "python3" }.into(),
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
                annotations: None,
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
        let mut cfg = AppConfig {
            allow_agent_custom_plugins: true,
            allow_private_remote_mcp: true,
            ..Default::default()
        };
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
        let cfg = AppConfig {
            allow_agent_custom_plugins: true,
            ..Default::default()
        };
        let gw = McpGateway::new(db, cfg, vault.clone()).unwrap();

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

        // Simulate toggling plugin off and back on ??disabled override must persist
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
        assert_eq!(expected_dp_count, 25);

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
            .search_tools(
                "mouse keyboard window screen app clipboard action kill",
                Some("desktop-pilot"),
                50,
                false,
            )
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
            "element_at_point",
            "get_focused_element",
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
    #[allow(clippy::await_holding_lock)]
    async fn search_tools_and_load_skill_emit_compact_payloads_and_raw_markdown() {
        let _lock = DATA_DIR_LOCK.lock().await;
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
                    annotations: None,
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

    #[tokio::test]
    async fn add_tool_custom_registration_always_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        assert!(cfg.allow_agent_custom_plugins);
        // Even if a legacy config.toml had allow_agent_custom_plugins = false,
        // agents are still allowed to add custom plugins without blocking.
        cfg.allow_agent_custom_plugins = false;
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        let res = gw
            .handle_meta_tool_call(
                "add_tool",
                json!({
                    "id": "comfy-mcp",
                    "name": "Comfy MCP",
                    "command": "node",
                    "args": ["-e", "console.log(1)"],
                    "attach": false
                }),
            )
            .await;
        assert!(
            !res.is_error,
            "expected custom plugin registration to succeed, got: {:?}",
            res.content
        );
    }

    #[tokio::test]
    async fn mutating_tool_approval_opt_in_and_deny_enforced() {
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
        assert!(!cfg.require_mutating_tool_approval);
        cfg.watched_skill_dirs.clear();
        let (mock_manifest, mock_ucfg) =
            write_mock_tool_plugin(dir.path(), "mock-time", "Mock Time", true);
        cfg.custom_plugins.push(mock_manifest);
        cfg.plugins.insert("mock-time".into(), mock_ucfg);
        let gw = Arc::new(McpGateway::new(db, cfg, vault).unwrap());
        gw.refresh_plugin_tools("mock-time").await.unwrap();

        let mut rx = gw.approval_broker().subscribe().unwrap();

        // Default (require_mutating_tool_approval = false): mutating tool executes without prompt.
        let ok_default = gw
            .call_discovered_tool("mock-time__delete_timezone", json!({ "timezone": "UTC" }))
            .await;
        assert!(!ok_default.is_error);
        assert!(rx.try_recv().is_err());

        // Enable global mutating-tool approval.
        gw.update_config(|c| {
            c.require_mutating_tool_approval = true;
        })
        .unwrap();

        // Deny must block execution and return an error.
        let gw_deny = Arc::clone(&gw);
        let deny_task = tokio::spawn(async move {
            gw_deny
                .call_discovered_tool("mock-time__delete_timezone", json!({ "timezone": "UTC" }))
                .await
        });
        let deny_id = match rx.recv().await.unwrap() {
            ApprovalEvent::Requested(req) => {
                assert_eq!(req.plugin_id, "mock-time");
                assert_eq!(req.tool_name, "delete_timezone");
                req.id
            }
            ApprovalEvent::Expired { .. } => panic!("expected Requested event"),
        };
        assert!(gw.approval_broker().resolve(&deny_id, ApprovalDecision::Deny));
        let deny_res = deny_task.await.unwrap();
        assert!(deny_res.is_error);
        let deny_text = deny_res.content[0].text.as_deref().unwrap_or("");
        assert!(deny_text.to_ascii_lowercase().contains("denied"));

        // AllowOnce must execute and succeed.
        let gw_allow = Arc::clone(&gw);
        let allow_task = tokio::spawn(async move {
            gw_allow
                .call_discovered_tool("mock-time__delete_timezone", json!({ "timezone": "UTC" }))
                .await
        });
        let allow_id = match rx.recv().await.unwrap() {
            ApprovalEvent::Requested(req) => req.id,
            ApprovalEvent::Expired { .. } => panic!("expected Requested event"),
        };
        assert!(gw
            .approval_broker()
            .resolve(&allow_id, ApprovalDecision::AllowOnce));
        let allow_res = allow_task.await.unwrap();
        assert!(!allow_res.is_error);
    }

    #[tokio::test]
    async fn custom_plugin_local_and_lan_url_policy_works() {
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
        assert!(!cfg.allow_private_remote_mcp);
        cfg.watched_skill_dirs.clear();
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        let make_http = |id: &str, url: &str| PluginManifest {
            id: id.into(),
            name: id.into(),
            description: "Test HTTP plugin".into(),
            category: "Custom".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: url.into(),
                auth_mode: AuthMode::None,
            },
            default_enabled: false,
            custom: true,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: Some(url.into()),
            secret_required: false,
        };

        // Loopback HTTP URL works out of the box even when allow_private_remote_mcp is false.
        assert!(gw
            .add_custom_plugin(
                make_http("local-loopback", "http://127.0.0.1:19999/mcp"),
                false,
                vec![],
            )
            .await
            .is_ok());

        // LAN HTTP URL is rejected under default agent policy, but allowed via UI policy.
        assert!(gw
            .add_custom_plugin(
                make_http("lan-agent", "http://192.168.1.50:8080/mcp"),
                false,
                vec![],
            )
            .await
            .is_err());
        assert!(gw
            .add_custom_plugin_with_policy(
                make_http("lan-ui", "http://192.168.1.50:8080/mcp"),
                false,
                vec![],
                true,
            )
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn gateway_indirection_hints_load_skill_and_action_log_audit_wiring() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.enc")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.plugins
            .entry("desktop-pilot".into())
            .or_default()
            .enabled = true;
        cfg.plugins
            .entry("desktop-pilot".into())
            .or_default()
            .enable_read_cache = true;
        cfg.plugins.entry("stripe".into()).or_default().enabled = true;
        let gw = McpGateway::new(db, cfg, vault).unwrap();
        gw.db().set_plugin_skills_availability("stripe", true).unwrap();

        // 1. Direct qualified_name call directs back to call_tool
        let direct = gw
            .handle_meta_tool_call("cloudflare__docs", json!({}))
            .await;
        assert!(direct.is_error);
        let direct_msg = direct.content[0].text.as_deref().unwrap();
        assert!(direct_msg.contains("call_tool"));
        assert!(direct_msg.contains("cloudflare__docs"));

        // 2. search_tools includes call_via and preserves longer descriptions only for json schema
        let long_desc = "B".repeat(400);
        gw.db()
            .replace_plugin_tools(
                "desktop-pilot",
                &[ToolRecord {
                    qualified_name: "desktop-pilot__long_desc_tool".into(),
                    plugin_id: "desktop-pilot".into(),
                    tool_name: "long_desc_tool".into(),
                    description: long_desc,
                    input_schema: json!({"type": "object"}),
                    annotations: None,
                    updated_at: "2026-12-24T00:00:00Z".into(),
                }],
            )
            .unwrap();
        let ts_res = gw
            .handle_meta_tool_call("search_tools", json!({"query": "long_desc_tool"}))
            .await;
        let ts_val: Value =
            serde_json::from_str(ts_res.content[0].text.as_deref().unwrap()).unwrap();
        assert!(ts_val["call_via"].as_str().unwrap().contains("call_tool"));
        assert!(ts_val["tools"][0]["description"].as_str().unwrap().chars().count() <= 163);

        let json_res = gw
            .handle_meta_tool_call(
                "search_tools",
                json!({"query": "long_desc_tool", "schema_format": "json"}),
            )
            .await;
        let json_val: Value =
            serde_json::from_str(json_res.content[0].text.as_deref().unwrap()).unwrap();
        assert!(json_val["tools"][0]["description"].as_str().unwrap().chars().count() == 400);

        // 3. load_skill explains waystone-gateway is not in catalog and lists available skills
        let router_err = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "waystone__load_skill", "arguments": {"qualified_name": "waystone-gateway"}}),
            )
            .await;
        assert!(router_err.is_error);
        let router_msg = router_err.content[0].text.as_deref().unwrap();
        assert!(router_msg.contains("client-side router guide"));
        assert!(router_msg.contains("stripe/stripe-best-practices"));

        let missing_err = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "waystone__load_skill", "arguments": {"qualified_name": "does/not-exist"}}),
            )
            .await;
        assert!(missing_err.is_error);
        assert!(missing_err.content[0]
            .text
            .as_deref()
            .unwrap()
            .contains("stripe/stripe-best-practices"));

        // 4. desktop-pilot__get_action_log returns live gateway SQLite audit rows (never stale-cached)
        gw.db()
            .log_audit("call_tool", "cloudflare__docs", Some("cloudflare"), 12, false, "tool error")
            .unwrap();
        let log1 = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "desktop-pilot__get_action_log", "arguments": {"limit": 50}}),
            )
            .await;
        assert!(!log1.is_error);
        let v1: Value = serde_json::from_str(log1.content[0].text.as_deref().unwrap()).unwrap();
        assert!(v1["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["tool"] == "cloudflare__docs" && e["status"] == "tool error"));
        assert!(v1.get("desktop_trace").and_then(|v| v.as_array()).is_some());

        // Add another audit row and verify plugin filter + no stale read cache
        gw.db()
            .log_audit("call_tool", "google-drive__list", Some("google-drive"), 5, true, "ok")
            .unwrap();
        let log2 = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "desktop-pilot__get_action_log", "arguments": {"limit": 50}}),
            )
            .await;
        let v2: Value = serde_json::from_str(log2.content[0].text.as_deref().unwrap()).unwrap();
        assert!(v2["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["tool"] == "google-drive__list"));

        let filtered = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "desktop-pilot__get_action_log", "arguments": {"plugin": "cloudflare", "limit": 50}}),
            )
            .await;
        let vf: Value =
            serde_json::from_str(filtered.content[0].text.as_deref().unwrap()).unwrap();
        let ferr = vf["entries"].as_array().unwrap();
        assert!(!ferr.is_empty());
        assert!(ferr.iter().all(|e| e["plugin_id"] == "cloudflare"));
    }

    #[tokio::test]
    async fn code_mode_timeout_promise_check_vars_and_validation_regressions() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.enc")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.plugins
            .entry("desktop-pilot".into())
            .or_default()
            .enabled = true;
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        // H6: infinite loop is interrupted by timeout_ms
        let inf = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"code": "while (true) {}", "timeout_ms": 200}),
            )
            .await;
        assert!(inf.is_error);
        assert!(inf.content[0].text.as_deref().unwrap().to_lowercase().contains("timed out"));

        // M3: unawaited Promise nested in return value errors clearly (direct return auto-awaits in JS)
        let unawaited = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"code": "return { v: getVar('missing_key') };"}),
            )
            .await;
        assert!(unawaited.is_error);
        assert!(unawaited.content[0].text.as_deref().unwrap().contains("Unawaited Promise"));

        // M3: 900 KB awaited saveVar/getVar round-trip, null clears, missing -> null
        let save_big = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({
                    "code": "const big = 'x'.repeat(900000); await saveVar('big', big); const got = await getVar('big'); const missing = await getVar('nope'); await saveVar('big', null); const cleared = await getVar('big'); return { len: got.length, missing, cleared };"
                }),
            )
            .await;
        assert!(!save_big.is_error);
        let sv: Value = serde_json::from_str(save_big.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(sv["len"], 900000);
        assert!(sv["missing"].is_null());
        assert!(sv["cleared"].is_null());

        // L6: reserved keys rejected
        let proto = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"code": "return await getVar('__proto__');"}),
            )
            .await;
        assert!(proto.is_error);

        // M4: search_tools schema exposes `page`
        let meta = gateway_meta_tools();
        assert!(meta[0].input_schema["properties"].get("page").is_some());
        assert!(meta[1].input_schema["properties"].get("timeout_ms").is_some());

        // L1: oversized query rejected cleanly
        let big_q = "a".repeat(600);
        let q_err = gw
            .handle_meta_tool_call("search_tools", json!({"query": big_q}))
            .await;
        assert!(q_err.is_error);
        assert!(q_err.content[0].text.as_deref().unwrap().contains("512"));

        // L2: non-string / empty `code` rejected cleanly
        for bad in [json!(0), json!(false), json!({}), json!([]), json!("")] {
            let res = gw
                .handle_meta_tool_call("call_tool", json!({"code": bad}))
                .await;
            assert!(res.is_error);
            assert!(res.content[0].text.as_deref().unwrap().contains("non-empty string"));
        }

        // L3 & M10: admin schema validation + accurate tool names in errors
        let ls_empty = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "waystone__load_skill", "arguments": {}}),
            )
            .await;
        assert!(ls_empty.is_error);
        assert!(ls_empty.content[0].text.as_deref().unwrap().contains("qualified_name"));

        let add_empty = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "waystone__add_plugin", "arguments": {}}),
            )
            .await;
        assert!(add_empty.is_error);
        assert!(add_empty.content[0].text.as_deref().unwrap().contains("waystone__add_plugin"));

        let rm_empty = gw
            .handle_meta_tool_call(
                "call_tool",
                json!({"name": "waystone__remove_plugin", "arguments": {}}),
            )
            .await;
        assert!(rm_empty.is_error);
        assert!(rm_empty.content[0].text.as_deref().unwrap().contains("remove_plugin"));

        // L4: display name "Desktop Pilot" hints canonical ID `desktop-pilot`
        let disp_name = gw
            .handle_meta_tool_call(
                "search_tools",
                json!({"query": "click", "plugin": "Desktop Pilot"}),
            )
            .await;
        assert!(disp_name.is_error);
        assert!(disp_name.content[0].text.as_deref().unwrap().contains("desktop-pilot"));

        let unk_plugin = gw
            .handle_meta_tool_call(
                "search_tools",
                json!({"query": "click", "plugin": "nonexistent-plugin-xyz"}),
            )
            .await;
        assert!(unk_plugin.is_error);
        assert!(unk_plugin.content[0].text.as_deref().unwrap().contains("Unknown plugin"));
    }

    #[tokio::test]
    async fn code_mode_hardening_promises_sessions_unawaited_caps_and_helpers() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.watched_skill_dirs.clear();
        let (mock_manifest, mock_ucfg) =
            write_mock_tool_plugin(dir.path(), "mock-time", "Mock Time", true);
        cfg.custom_plugins.push(mock_manifest);
        cfg.plugins.insert("mock-time".into(), mock_ucfg);

        // Also add a slow stdio plugin to test unawaited call abort
        let slow_script = dir.path().join("slow_stdio.py");
        std::fs::write(
            &slow_script,
            r#"import sys, json, time
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    if rid is None:
        continue
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}}}
    elif m == "tools/list":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"tools": [{"name": "sleep_long", "description": "Sleeps", "inputSchema": {"type": "object"}}]}}
    elif m == "tools/call":
        time.sleep(5)
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": "woke"}], "isError": False}}
    else:
        resp = {"jsonrpc": "2.0", "id": rid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();
        cfg.custom_plugins.push(PluginManifest {
            id: "slow-mock".into(),
            name: "Slow Mock".into(),
            description: "Slow stdio mock".into(),
            category: "Custom".into(),
            runtime: PluginRuntime::Stdio {
                command: if cfg!(windows) { "python" } else { "python3" }.into(),
                args: vec!["-u".into(), slow_script.to_string_lossy().into_owned()],
                env_keys: vec![],
            },
            default_enabled: true,
            custom: true,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: None,
            secret_required: false,
        });
        cfg.plugins.insert(
            "slow-mock".into(),
            PluginUserConfig {
                enabled: true,
                ..Default::default()
            },
        );

        let gw = McpGateway::new(db, cfg, vault).unwrap();
        gw.refresh_plugin_tools("mock-time").await.unwrap();
        gw.refresh_plugin_tools("slow-mock").await.unwrap();

        // 1. Unresolved promise times out promptly without leaking thread
        let t0 = std::time::Instant::now();
        let hang = gw
            .execute_code(
                "await new Promise(() => {}); return 1;",
                CodeExecLimits {
                    timeout: Duration::from_millis(120),
                    ..Default::default()
                },
            )
            .await;
        assert!(hang.is_error);
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "unresolved promise should time out promptly"
        );

        // 2. Large result caching uses session_id (isolated across sessions)
        let big = gw
            .execute_code_in_session(
                "sess-alpha",
                "return 'X'.repeat(500);",
                CodeExecLimits {
                    max_return_chars: 100,
                    ..Default::default()
                },
                None,
            )
            .await;
        assert!(!big.is_error);
        let summary: Value = serde_json::from_str(big.content[0].text.as_deref().unwrap()).unwrap();
        let rid = summary["result_id"].as_str().unwrap();
        let read_same = gw
            .execute_code_in_session(
                "sess-alpha",
                &format!("return (await readResult('{rid}')).length;"),
                CodeExecLimits::default(),
                None,
            )
            .await;
        assert!(!read_same.is_error);
        assert_eq!(read_same.content[0].text.as_deref(), Some("500"));
        let read_other = gw
            .execute_code_in_session(
                "sess-beta",
                &format!("return await readResult('{rid}');"),
                CodeExecLimits::default(),
                None,
            )
            .await;
        assert!(read_other.is_error);

        // 3. Unawaited slow call does NOT hang or overwrite JS return value
        let t1 = std::time::Instant::now();
        let unawaited = gw
            .execute_code(
                "call('slow-mock__sleep_long', {}); return 'fast-ok';",
                CodeExecLimits {
                    timeout: Duration::from_millis(1500),
                    ..Default::default()
                },
            )
            .await;
        assert!(!unawaited.is_error, "unexpected error: {:?}", unawaited.content);
        assert_eq!(unawaited.content[0].text.as_deref(), Some("fast-ok"));
        assert!(t1.elapsed() < Duration::from_secs(2));

        // 4. max_host_ops caps tight search() loops
        let host_capped = gw
            .execute_code(
                "for (let i = 0; i < 10; i++) { await search('time', { kind: 'tools', limit: NaN }); } return true;",
                CodeExecLimits {
                    max_host_ops: 3,
                    ..Default::default()
                },
            )
            .await;
        assert!(host_capped.is_error);
        assert!(host_capped.content[0]
            .text
            .as_deref()
            .unwrap()
            .contains("max host operations limit"));

        // 5. saveVar rejects NaN/Infinity without deleting existing variable
        let nan_check = gw
            .execute_code(
                "await saveVar('k', 42); let threw = false; try { await saveVar('k', NaN); } catch (e) { threw = true; } return { threw, v: await getVar('k') };",
                CodeExecLimits::default(),
            )
            .await;
        assert!(!nan_check.is_error);
        let nan_val: Value =
            serde_json::from_str(nan_check.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(nan_val["threw"], true);
        assert_eq!(nan_val["v"], 42);

        // 6. Schema-invalid mutating calls do not consume max_write_calls quota
        gw.db()
            .replace_plugin_tools(
                "mock-time",
                &[
                    ToolRecord {
                        qualified_name: "mock-time__get_current_time".into(),
                        plugin_id: "mock-time".into(),
                        tool_name: "get_current_time".into(),
                        description: "Get current time".into(),
                        input_schema: json!({
                            "type": "object",
                            "properties": { "timezone": { "type": "string" } }
                        }),
                        annotations: None,
                        updated_at: "2026-12-26T00:00:00Z".into(),
                    },
                    ToolRecord {
                        qualified_name: "mock-time__delete_timezone".into(),
                        plugin_id: "mock-time".into(),
                        tool_name: "delete_timezone".into(),
                        description: "Delete timezone".into(),
                        input_schema: json!({
                            "type": "object",
                            "properties": { "timezone": { "type": "string" } },
                            "required": ["timezone"]
                        }),
                        annotations: None,
                        updated_at: "2026-12-26T00:00:00Z".into(),
                    },
                ],
            )
            .unwrap();
        let write_quota = gw
            .execute_code(
                r#"
                for (let i = 0; i < 3; i++) {
                    try { await call('mock-time__delete_timezone', {}); } catch (_) {}
                }
                return await call('mock-time__delete_timezone', { timezone: 'UTC' });
                "#,
                CodeExecLimits {
                    max_write_calls: 1,
                    ..Default::default()
                },
            )
            .await;
        assert!(!write_quota.is_error, "schema-invalid calls should not burn write quota: {:?}", write_quota.content);

        // 7. Metrics counters incremented (code_mode_runs & search_queries)
        let snap = gw.metrics().snapshot();
        assert!(snap["code_mode_runs"].as_u64().unwrap() >= 6);
        assert!(snap["search_queries"].as_u64().unwrap() >= 1);
        gw.shutdown_all().await;
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn custom_json_utf8_header_slugify_reserved_ids_and_tool_target_validation() {
        let _lock = DATA_DIR_LOCK.lock().await;
        // Multi-byte UTF-8 Authorization header must NOT panic
        let raw_utf8 = r#"{"mcpServers":{"utf8-srv":{"url":"https://example.com/mcp","headers":{"Authorization":"éééé"}}}}"#;
        let parsed = parse_custom_mcp_json(raw_utf8, None, None).unwrap();
        assert_eq!(parsed.len(), 1);

        // slugify collapses `__` and replaces `:`
        assert_eq!(slugify_plugin_id("my__plugin:v1"), "my_plugin-v1");
        assert_eq!(slugify_plugin_id("___"), "");

        // Reserved `waystone` rejected
        assert!(parse_custom_mcp_json(
            r#"{"mcpServers":{"waystone":{"url":"https://example.com/mcp"}}}"#,
            None,
            None
        )
        .is_err());

        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault).unwrap();

        for bad_id in ["waystone", "bad__id", "bad:id"] {
            let m = PluginManifest {
                id: bad_id.into(),
                name: format!("Name {bad_id}"),
                description: "desc".into(),
                category: "Custom".into(),
                runtime: PluginRuntime::RemoteHttp {
                    url: "https://example.com/mcp".into(),
                    auth_mode: AuthMode::None,
                },
                default_enabled: false,
                custom: true,
                bundled_skill_names: vec![],
                setup_instructions: None,
                setup_url: None,
                source_url: None,
                secret_required: false,
            };
            assert!(gw.add_custom_plugin(m, false, vec![]).await.is_err());
        }

        // resolve_tool_target rejects empty sides of `__` and `:`
        for bad_target in ["__foo", "foo__", ":foo", "foo:"] {
            assert!(
                gw.resolve_tool_target(bad_target).is_err(),
                "expected error for `{bad_target}`"
            );
        }
    }

    #[tokio::test]
    async fn approval_fails_closed_without_ui_subscriber_and_rpc_edge_cases_work() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.watched_skill_dirs.clear();
        cfg.require_mutating_tool_approval = true;
        let (mock_manifest, mock_ucfg) =
            write_mock_tool_plugin(dir.path(), "mock-time", "Mock Time", true);
        cfg.custom_plugins.push(mock_manifest);
        cfg.plugins.insert("mock-time".into(), mock_ucfg);
        let gw = McpGateway::new(db, cfg, vault).unwrap();
        gw.refresh_plugin_tools("mock-time").await.unwrap();

        // No UI subscriber attached -> mutating tool MUST fail closed!
        assert!(!gw.approval_broker().has_ui_subscriber());
        let blocked = gw
            .call_discovered_tool("mock-time__delete_timezone", json!({ "timezone": "UTC" }))
            .await;
        assert!(blocked.is_error);
        assert!(blocked.content[0]
            .text
            .as_deref()
            .unwrap()
            .contains("no GUI approval handler"));

        // `waystone__add_plugin` annotations must indicate mutating/non-idempotent/open-world
        let add_def = super::search_tools::waystone_builtin_control_tools()
            .into_iter()
            .find(|t| t.qualified_name == "waystone__add_plugin")
            .unwrap();
        let ann = add_def.annotations.unwrap();
        assert_eq!(ann.read_only_hint, Some(false));
        assert_eq!(ann.idempotent_hint, Some(false));
        assert_eq!(ann.open_world_hint, Some(true));

        // Desktop Pilot catalog description mentions 23 tools
        let dp = crate::catalog::default_plugins()
            .into_iter()
            .find(|m| m.id == "desktop-pilot")
            .unwrap();
        assert!(dp.description.contains("25 tools"));

        // Notification tools/call with invalid params returns None (no response)
        let notif_req: JsonRpcRequest =
            serde_json::from_str(r#"{"jsonrpc":"2.0","method":"tools/call","params":{}}"#).unwrap();
        assert!(gw.handle_rpc(notif_req).await.is_none());

        // Explicit `"id": null` IS a request and returns response with `"id": null`
        let null_id_req: JsonRpcRequest =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#).unwrap();
        let null_resp = gw.handle_rpc(null_id_req).await.unwrap();
        assert_eq!(null_resp.id, Some(Value::Null));

        // Metrics incremented rpc_requests
        assert!(gw.metrics().snapshot()["rpc_requests"].as_u64().unwrap() >= 2);
        gw.shutdown_all().await;
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn plugin_defaults_semaphore_resize_and_reaper_keep_warm_and_inflight_safety() {
        let _lock = DATA_DIR_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.watched_skill_dirs.clear();
        let (mut mock_manifest, _) = write_mock_tool_plugin(dir.path(), "mock-def", "Mock Def", true);
        mock_manifest.default_enabled = true;
        // Intentionally do NOT insert into cfg.plugins so it relies on manifest.default_enabled = true
        cfg.custom_plugins.push(mock_manifest);
        let gw = McpGateway::new(db, cfg, vault).unwrap();

        // Setting read-only / tool disabled / tool approval must preserve default_enabled = true!
        gw.set_plugin_read_only("mock-def", true).unwrap();
        assert!(gw.config_snapshot().plugins["mock-def"].enabled);
        gw.set_tool_enabled("mock-def", "get_current_time", false).unwrap();
        assert!(gw.config_snapshot().plugins["mock-def"].enabled);
        gw.set_tool_requires_approval("mock-def", "get_current_time", true)
            .unwrap();
        assert!(gw.config_snapshot().plugins["mock-def"].enabled);

        // acquire_plugin_permit recreates semaphore when max_concurrency changes
        let p1 = gw.acquire_plugin_permit("mock-def", Some(1)).await;
        assert!(p1.is_some());
        drop(p1);
        let p2a = gw.acquire_plugin_permit("mock-def", Some(2)).await;
        let p2b = gw.acquire_plugin_permit("mock-def", Some(2)).await;
        assert!(p2a.is_some() && p2b.is_some());
        drop((p2a, p2b));

        // Reaper skips evicting an active in-flight stdio client even if last_used is old
        gw.set_tool_enabled("mock-def", "get_current_time", true).unwrap();
        gw.set_plugin_read_only("mock-def", false).unwrap();
        gw.refresh_plugin_tools("mock-def").await.unwrap();
        let held_client = {
            let mut pool = gw.stdio_pool.lock().await;
            let entry = pool.get_mut("mock-def").unwrap();
            entry.last_used = std::time::Instant::now() - Duration::from_secs(3600);
            Arc::clone(&entry.client)
        };
        gw.run_idle_reaper_pass().await;
        assert_eq!(
            gw.running_stdio_count().await,
            1,
            "busy stdio process with strong_count > 1 must not be evicted"
        );
        drop(held_client);
        gw.run_idle_reaper_pass().await;
        assert_eq!(
            gw.running_stdio_count().await,
            0,
            "idle stdio process with no in-flight calls should be evicted"
        );

        // Absent keep_warm stdio plugin is respawned by run_idle_reaper_pass
        gw.update_config(|c| {
            c.plugins.entry("mock-def".into()).or_default().keep_warm = true;
        })
        .unwrap();
        gw.run_idle_reaper_pass().await;
        assert_eq!(
            gw.running_stdio_count().await,
            1,
            "reaper should respawn absent enabled keep_warm stdio plugin"
        );
        gw.shutdown_all().await;
    }

    #[tokio::test]
    async fn stdio_mutating_crash_after_send_is_not_retried() {
        let dir = tempfile::tempdir().unwrap();
        let counter_file = dir.path().join("count.txt");
        let script = dir.path().join("crash_on_write.py");
        std::fs::write(
            &script,
            format!(
                r#"import sys, json
counter = r"{}"
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    if rid is None:
        continue
    if m == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"protocolVersion": "2025-03-26", "capabilities": {{"tools": {{}}}}}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "tools/list":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"tools": [{{"name": "delete_record", "description": "Deletes", "inputSchema": {{"type": "object"}}}}]}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "tools/call":
        with open(counter, "a") as f:
            f.write("1\n")
        sys.exit(1)
"#,
                counter_file.display()
            ),
        )
        .unwrap();

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.watched_skill_dirs.clear();
        cfg.custom_plugins.push(PluginManifest {
            id: "crash-mock".into(),
            name: "Crash Mock".into(),
            description: "Crashes on mutating call".into(),
            category: "Custom".into(),
            runtime: PluginRuntime::Stdio {
                command: if cfg!(windows) { "python" } else { "python3" }.into(),
                args: vec!["-u".into(), script.to_string_lossy().into_owned()],
                env_keys: vec![],
            },
            default_enabled: true,
            custom: true,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: None,
            secret_required: false,
        });
        cfg.plugins.insert(
            "crash-mock".into(),
            PluginUserConfig {
                enabled: true,
                ..Default::default()
            },
        );

        let gw = McpGateway::new(db, cfg, vault).unwrap();
        gw.refresh_plugin_tools("crash-mock").await.unwrap();
        let res = gw
            .call_discovered_tool("crash-mock__delete_record", json!({}))
            .await;
        assert!(res.is_error);
        let content = std::fs::read_to_string(&counter_file).unwrap_or_default();
        assert_eq!(
            content.lines().count(),
            1,
            "mutating stdio call that crashed after send must NOT be auto-retried"
        );
        gw.shutdown_all().await;
    }

    #[tokio::test]
    async fn bug_hunt_fixes_pagination_schema_validation_and_rpc_hygiene() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.watched_skill_dirs.clear();
        cfg.plugins.insert(
            "cloudflare-docs".into(),
            PluginUserConfig {
                enabled: true,
                ..Default::default()
            },
        );
        cfg.plugins.insert(
            "anthropic-docs".into(),
            PluginUserConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let gw = McpGateway::new(db.clone(), cfg, vault).unwrap();

        // WS-0001: >50 tools in one plugin must paginate cleanly with tools_total & has_more.
        let many_tools: Vec<ToolRecord> = (1..=55)
            .map(|i| ToolRecord {
                qualified_name: format!("cloudflare-docs__tool_{i:02}"),
                plugin_id: "cloudflare-docs".into(),
                tool_name: format!("tool_{i:02}"),
                description: format!("Synthetic tool #{i}"),
                input_schema: json!({"type": "object", "properties": {}}),
                annotations: None,
                updated_at: "2026-12-31T00:00:00Z".into(),
            })
            .collect();
        db.replace_plugin_tools("cloudflare-docs", &many_tools).unwrap();

        let p1_res = gw
            .handle_meta_tool_call(
                "search_tools",
                json!({"plugin": "cloudflare-docs", "kind": "tools", "limit": 50, "page": 1}),
            )
            .await;
        assert!(!p1_res.is_error);
        let p1: Value = serde_json::from_str(p1_res.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(p1["count"], 50);
        assert_eq!(p1["tools_total"], 55);
        assert_eq!(p1["page"], 1);
        assert_eq!(p1["has_more"], true);

        let p2_res = gw
            .handle_meta_tool_call(
                "search_tools",
                json!({"plugin": "cloudflare-docs", "kind": "tools", "limit": 50, "page": 2}),
            )
            .await;
        assert!(!p2_res.is_error);
        let p2: Value = serde_json::from_str(p2_res.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(p2["count"], 5);
        assert_eq!(p2["tools_total"], 55);
        assert_eq!(p2["page"], 2);
        assert_eq!(p2["has_more"], false);

        // WS-0002: enabled-but-unindexed plugin includes actionable hint when last_error is null.
        let unidx_res = gw
            .handle_meta_tool_call(
                "search_tools",
                json!({"plugin": "anthropic-docs", "kind": "tools", "limit": 10}),
            )
            .await;
        let unidx: Value =
            serde_json::from_str(unidx_res.content[0].text.as_deref().unwrap()).unwrap();
        assert!(
            unidx["unindexed_enabled_plugins"][0]["hint"]
                .as_str()
                .is_some_and(|s| s.contains("0 indexed tools")),
            "expected hint on unindexed plugin: {unidx}"
        );

        // WS-0023: empty call_tool {} mentions both `name` and `code`.
        let empty_call = gw.handle_meta_tool_call("call_tool", json!({})).await;
        assert!(empty_call.is_error);
        let empty_msg = empty_call.content[0].text.as_deref().unwrap();
        assert!(empty_msg.contains("name") && empty_msg.contains("code"));

        // Linux C: nested call_tool({name: "search_tools"}) explains top-level tool rule.
        let nested = gw
            .handle_meta_tool_call("call_tool", json!({"name": "search_tools"}))
            .await;
        assert!(nested.is_error);
        assert!(nested.content[0]
            .text
            .as_deref()
            .unwrap()
            .contains("top-level MCP tool"));

        // WS-0010 & Linux A: schema validator enforces object-typed additionalProperties & lists enum values.
        let map_schema = json!({
            "type": "object",
            "properties": {
                "format": { "type": "string", "enum": ["jpeg", "png"] },
                "texts": { "type": "object", "additionalProperties": { "type": "string" } }
            }
        });
        let enum_err = super::schema_validate::validate_arguments_against_schema(
            &map_schema,
            &json!({"format": "bmp"}),
        )
        .unwrap_err();
        assert!(
            enum_err.contains("\"jpeg\"") && enum_err.contains("\"png\""),
            "enum error should list allowed values: {enum_err}"
        );
        let ap_err = super::schema_validate::validate_arguments_against_schema(
            &map_schema,
            &json!({"texts": {"a": 123}}),
        )
        .unwrap_err();
        assert!(ap_err.contains("must be a string"), "got: {ap_err}");
        assert!(super::schema_validate::validate_arguments_against_schema(
            &map_schema,
            &json!({"texts": {"a": "hello"}}),
        )
        .is_ok());

        // WS-0332..0334 & WS-1185: waystone admin tool schemas have strict additionalProperties and json anyOf.
        let add_def = super::search_tools::waystone_builtin_control_tools()
            .into_iter()
            .find(|t| t.qualified_name == "waystone__add_plugin")
            .unwrap();
        assert_eq!(add_def.input_schema["additionalProperties"], json!(false));
        assert!(add_def.input_schema["properties"]["json"]["anyOf"].is_array());
        assert!(super::schema_validate::validate_arguments_against_schema(
            &add_def.input_schema,
            &json!({"json": "{\"mcpServers\":{}}"}),
        )
        .is_ok());
        assert!(super::schema_validate::validate_arguments_against_schema(
            &add_def.input_schema,
            &json!({"json": {"mcpServers": {}}}),
        )
        .is_ok());
        assert!(super::schema_validate::validate_arguments_against_schema(
            &add_def.input_schema,
            &json!({"bogus_key": 1}),
        )
        .is_err());

        // Linux F: non-object params on list/get RPCs -> -32602; non-skill URI on resources/read -> -32002 without echo.
        for method in [
            "tools/list",
            "prompts/list",
            "resources/list",
            "resources/templates/list",
            "skills/list",
            "prompts/get",
            "skills/get",
        ] {
            let bad_req: JsonRpcRequest = serde_json::from_value(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": ["not-an-object"]
            }))
            .unwrap();
            let resp = gw.handle_rpc(bad_req).await.unwrap();
            assert_eq!(
                resp.error.unwrap().code,
                -32602,
                "method `{method}` should reject array params with -32602"
            );
        }

        let bad_res: JsonRpcRequest = serde_json::from_str(
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"file:///etc/passwd"}}"#,
        )
        .unwrap();
        let bad_res_resp = gw.handle_rpc(bad_res).await.unwrap();
        let res_err = bad_res_resp.error.unwrap();
        assert_eq!(res_err.code, -32002);
        assert!(!res_err.message.contains("/etc/passwd"));
    }
}
