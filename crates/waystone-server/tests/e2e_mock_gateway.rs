use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use waystone_agents::{
    connect_agent_with_env, detect_all_agents_with_env, disconnect_agent_with_env, WindowsEnvDirs,
};
use waystone_core::{
    AgentKind, AgentTransport, AppConfig, AuthMode, Database, PluginManifest, PluginRuntime,
    PluginUserConfig, SecretVault,
};
use waystone_mcp::McpGateway;
use waystone_server::{build_router, AppState};

const MOCK_STDIO_PY: &str = r#"import sys, json, os

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    req_id = req.get("id")
    method = req.get("method", "")

    if method == "notifications/initialized" or req_id is None:
        continue

    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock-stdio-mcp", "version": "1.0.0"},
            },
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "echo",
                        "description": "Echo text plus MOCK_SECRET from env",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"text": {"type": "string"}},
                            "required": ["text"],
                        },
                    },
                    {
                        "name": "ping_collide",
                        "description": "Mock stdio colliding tool name",
                        "inputSchema": {"type": "object", "properties": {}},
                    },
                    {
                        "name": "fail_tool",
                        "description": "Returns MCP isError=true",
                        "inputSchema": {"type": "object", "properties": {}},
                    },
                    {
                        "name": "protocol_error",
                        "description": "Returns JSON-RPC error -32602",
                        "inputSchema": {"type": "object", "properties": {}},
                    },
                    {
                        "name": "crash_now",
                        "description": "Exits immediately with non-zero code",
                        "inputSchema": {"type": "object", "properties": {}},
                    },
                ]
            },
        }
    elif method == "tools/call":
        params = req.get("params") or {}
        name = params.get("name", "")
        args = params.get("arguments") or {}
        if name == "echo":
            secret = os.environ.get("MOCK_SECRET", "")
            msg = f"stdio:{args.get('text', '')}|secret={secret}"
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {"content": [{"type": "text", "text": msg}], "isError": False},
            }
        elif name == "ping_collide":
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": "from-mock-stdio"}],
                    "isError": False,
                },
            }
        elif name == "fail_tool":
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": "mock stdio tool failed"}],
                    "isError": True,
                },
            }
        elif name == "protocol_error":
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32602, "message": "Invalid mock params"},
            }
        elif name == "crash_now":
            sys.stderr.write("mock stdio intentional crash\n")
            sys.stderr.flush()
            sys.exit(1)
        else:
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {"code": -32601, "message": f"Unknown tool: {name}"},
            }
    else:
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32601, "message": f"Unknown method: {method}"},
        }

    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

#[derive(Clone, Default)]
struct MockSkillServerState {
    version: Arc<Mutex<u32>>,
}

async fn spawn_mock_http_mcp() -> SocketAddr {
    async fn handle_mcp(headers: HeaderMap, Json(req): Json<Value>) -> Response {
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if auth != "Bearer test-http-secret" {
            return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
        }

        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");

        match method {
            "initialize" => {
                let body = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-http-mcp", "version": "1.0.0" }
                    }
                });
                let mut resp = (StatusCode::OK, Json(body)).into_response();
                resp.headers_mut().insert(
                    axum::http::HeaderName::from_static("mcp-session-id"),
                    axum::http::HeaderValue::from_static("mock-http-sess-1"),
                );
                resp
            }
            "tools/list" => (
                StatusCode::OK,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [
                            {
                                "name": "greet",
                                "description": "Mock remote HTTP greeting tool",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": { "name": { "type": "string" } },
                                    "required": ["name"]
                                }
                            },
                            {
                                "name": "sse_stream",
                                "description": "Returns a text/event-stream SSE MCP response",
                                "inputSchema": { "type": "object", "properties": {} }
                            },
                            {
                                "name": "ping_collide",
                                "description": "Mock HTTP colliding tool name",
                                "inputSchema": { "type": "object", "properties": {} }
                            },
                            {
                                "name": "http_error",
                                "description": "Returns HTTP 500 Internal Server Error",
                                "inputSchema": { "type": "object", "properties": {} }
                            }
                        ]
                    }
                })),
            )
                .into_response(),
            "tools/call" => {
                let params = req.get("params").cloned().unwrap_or(Value::Null);
                let tool = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(Value::Null);
                match tool {
                    "greet" => {
                        let who = args.get("name").and_then(|v| v.as_str()).unwrap_or("world");
                        (
                            StatusCode::OK,
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": format!("hello {who} from mock-http") }],
                                    "isError": false
                                }
                            })),
                        )
                            .into_response()
                    }
                    "sse_stream" => {
                        let payload = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "from-mock-sse" }],
                                "isError": false
                            }
                        });
                        let body = format!("event: message\ndata: {payload}\n\n");
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            body,
                        )
                            .into_response()
                    }
                    "ping_collide" => (
                        StatusCode::OK,
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": "from-mock-http" }],
                                "isError": false
                            }
                        })),
                    )
                        .into_response(),
                    "http_error" => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "mock upstream HTTP 500",
                    )
                        .into_response(),
                    _ => (
                        StatusCode::OK,
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": format!("Unknown tool {tool}") }
                        })),
                    )
                        .into_response(),
                }
            }
            _ => (
                StatusCode::OK,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("Unknown method {method}") }
                })),
            )
                .into_response(),
        }
    }

    let app = Router::new().route("/mcp", post(handle_mcp));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn spawn_mock_skill_link_server() -> (SocketAddr, MockSkillServerState) {
    async fn handle_dynamic(
        State(state): State<MockSkillServerState>,
        headers: HeaderMap,
    ) -> Response {
        let v = *state.version.lock().unwrap();
        let etag = format!("\"mock-skill-v{v}\"");
        if let Some(inm) = headers
            .get(header::IF_NONE_MATCH)
            .and_then(|h| h.to_str().ok())
        {
            if inm.trim() == etag {
                return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
            }
        }
        let body = format!(
            "---\nname: dynamic-linked\nqualifiedName: mock-owner/dynamic-linked\nowner: mock-owner\ncategory: testing\ntags: [mock, sync]\nversion: \"{v}.0\"\ndescription: Mock linked skill version {v}\n---\n# Dynamic Linked Skill v{v}\nBody content v{v}."
        );
        (StatusCode::OK, [(header::ETAG, etag)], body).into_response()
    }

    async fn handle_missing() -> StatusCode {
        StatusCode::NOT_FOUND
    }

    let state = MockSkillServerState {
        version: Arc::new(Mutex::new(1)),
    };
    let app = Router::new()
        .route("/skills/dynamic/SKILL.md", get(handle_dynamic))
        .route("/skills/missing/SKILL.md", get(handle_missing))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, state)
}

async fn spawn_gateway_server(
    gw: Arc<McpGateway>,
) -> (SocketAddr, broadcast::Receiver<()>) {
    let (oauth_tx, _) = broadcast::channel(16);
    let (show_tx, show_rx) = broadcast::channel(16);
    let app = build_router(AppState::new(gw, oauth_tx, show_tx));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, show_rx)
}

/// Mock AI Agent client communicating with Waystone's Streamable HTTP `/mcp` + Skill REST routes.
struct MockAgentClient {
    http: reqwest::Client,
    base_url: String,
    next_id: u64,
    session_id: Option<String>,
}

impl MockAgentClient {
    fn new(addr: SocketAddr) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: format!("http://{addr}"),
            next_id: 1,
            session_id: None,
        }
    }

    async fn rpc(&mut self, method: &str, params: Value) -> (reqwest::StatusCode, Value) {
        let id = self.next_id;
        self.next_id += 1;
        let mut req = self
            .http
            .post(format!("{}/mcp", self.base_url))
            .json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            }));
        if let Some(ref sid) = self.session_id {
            req = req.header("Mcp-Session-Id", sid.as_str());
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        if let Some(hdr) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            self.session_id = Some(hdr.to_string());
        }
        let val: Value = resp.json().await.unwrap();
        (status, val)
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> reqwest::StatusCode {
        let mut req = self
            .http
            .post(format!("{}/mcp", self.base_url))
            .json(&json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": params
            }));
        if let Some(ref sid) = self.session_id {
            req = req.header("Mcp-Session-Id", sid.as_str());
        }
        req.send().await.unwrap().status()
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        let (status, resp) = self
            .rpc(
                "tools/call",
                json!({
                    "name": "call_tool",
                    "arguments": {
                        "name": name,
                        "arguments": arguments
                    }
                }),
            )
            .await;
        assert_eq!(status, reqwest::StatusCode::OK);
        resp["result"].clone()
    }

    async fn meta_call(&mut self, name: &str, arguments: Value) -> Value {
        let (status, resp) = self
            .rpc(
                "tools/call",
                json!({
                    "name": name,
                    "arguments": arguments
                }),
            )
            .await;
        assert_eq!(status, reqwest::StatusCode::OK);
        resp["result"].clone()
    }
}

#[tokio::test]
async fn comprehensive_mock_mcp_and_mock_agent_e2e() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("waystone_data");
    std::fs::create_dir_all(&data_dir).unwrap();
    // Isolate config writes from real %APPDATA%\Waystone
    std::env::set_var("WAYSTONE_DATA_DIR", &data_dir);
    std::env::set_var("WAYSTONE_ALLOW_INSECURE_SKILL_URLS", "1");

    let mock_stdio_script = temp.path().join("mock_stdio_mcp.py");
    std::fs::write(&mock_stdio_script, MOCK_STDIO_PY).unwrap();

    // Skill directory containing an uncategorized skill with sidecar files
    let sidecar_skill_dir = temp.path().join("custom_skills").join("sidecar-skill");
    std::fs::create_dir_all(sidecar_skill_dir.join("references")).unwrap();
    std::fs::write(
        sidecar_skill_dir.join("SKILL.md"),
        "---\nname: sidecar-skill\nqualifiedName: mock-owner/sidecar-skill\nowner: mock-owner\ncategory: \"\"\ntags: [sidecar, extra]\ndescription: Uncategorized local skill with sidecar file\n---\n# Sidecar Skill\nSee references/notes.txt.",
    )
    .unwrap();
    std::fs::write(
        sidecar_skill_dir.join("references").join("notes.txt"),
        "secret sidecar notes content",
    )
    .unwrap();

    // Start mock remote HTTP/SSE MCP server + mock Skill Link server
    let mock_http_addr = spawn_mock_http_mcp().await;
    let (mock_link_addr, mock_link_state) = spawn_mock_skill_link_server().await;

    // Configure Waystone with mock-stdio + mock-http + gitlab (unauthenticated OAuth) + attachable custom stdio
    let mut cfg = AppConfig {
        port: 0,
        watched_skill_dirs: vec![],
        allow_agent_custom_plugins: true,
        allow_private_remote_mcp: true,
        ..Default::default()
    };
    cfg.plugins.insert(
        "mock-stdio".into(),
        PluginUserConfig {
            enabled: true,
            ..Default::default()
        },
    );
    cfg.plugins.insert(
        "mock-http".into(),
        PluginUserConfig {
            enabled: true,
            ..Default::default()
        },
    );
    cfg.plugins.insert(
        "gitlab".into(),
        PluginUserConfig {
            enabled: true,
            ..Default::default()
        },
    );
    cfg.custom_plugins.push(PluginManifest {
        id: "mock-attachable".into(),
        name: "Mock Attachable".into(),
        description: "Disabled custom stdio server attached dynamically via add_tool".into(),
        category: "Testing".into(),
        runtime: PluginRuntime::Stdio {
            command: "python".into(),
            args: vec![
                "-u".into(),
                mock_stdio_script.to_string_lossy().into_owned(),
            ],
            env_keys: vec![],
        },
        default_enabled: false,
        custom: true,
        bundled_skill_names: vec![],
        setup_instructions: None,
        setup_url: None,
        source_url: None,
        secret_required: false,
    });
    cfg.custom_plugins.push(PluginManifest {
        id: "mock-stdio".into(),
        name: "Mock Stdio MCP".into(),
        description: "Local mock stdio MCP server".into(),
        category: "Testing".into(),
        runtime: PluginRuntime::Stdio {
            command: "python".into(),
            args: vec![
                "-u".into(),
                mock_stdio_script.to_string_lossy().into_owned(),
            ],
            env_keys: vec!["MOCK_SECRET".into()],
        },
        default_enabled: true,
        custom: true,
        bundled_skill_names: vec![],
        setup_instructions: None,
        setup_url: None,
        source_url: None,
        secret_required: false,
    });
    cfg.custom_plugins.push(PluginManifest {
        id: "mock-http".into(),
        name: "Mock HTTP MCP".into(),
        description: "Mock remote HTTP/SSE MCP server".into(),
        category: "Testing".into(),
        runtime: PluginRuntime::RemoteHttp {
            url: format!("http://{mock_http_addr}/mcp"),
            auth_mode: AuthMode::BearerSecret {
                secret_key: "API_TOKEN".into(),
                hint: "Bearer secret".into(),
            },
        },
        default_enabled: true,
        custom: true,
        bundled_skill_names: vec![],
        setup_instructions: None,
        setup_url: None,
        source_url: None,
        secret_required: false,
    });

    let db = Database::open_in_memory().unwrap();
    let vault = SecretVault::open_path(data_dir.join("secrets.bin")).unwrap();
    vault
        .set("secret:mock-stdio:MOCK_SECRET", "dpapi-stdio-42")
        .unwrap();
    vault
        .set("secret:mock-http:API_TOKEN", "test-http-secret")
        .unwrap();

    // Index uncategorized sidecar skill via real disk directory sync
    waystone_skills::sync_skill_directories(
        &db,
        &[temp
            .path()
            .join("custom_skills")
            .to_string_lossy()
            .into_owned()],
    )
    .unwrap();

    let gw = McpGateway::new(db, cfg.clone(), vault.clone()).unwrap();
    assert_eq!(gw.refresh_plugin_tools("mock-stdio").await.unwrap(), 5);
    gw.stop_stdio_plugin("mock-stdio").await;
    assert_eq!(gw.refresh_plugin_tools("mock-http").await.unwrap(), 4);

    let (gw_addr, mut show_rx) = spawn_gateway_server(Arc::clone(&gw)).await;
    let mut agent = MockAgentClient::new(gw_addr);

    // =========================================================================
    // 1. Mock Agent Config Injection (Both Stdio & Streamable HTTP)
    // =========================================================================
    let mock_home = temp.path().join("mock_agent_home");
    let agent_env = WindowsEnvDirs {
        user_profile: mock_home.join("profile"),
        app_data: mock_home.join("roaming"),
        local_app_data: mock_home.join("local"),
    };
    std::fs::create_dir_all(&agent_env.user_profile).unwrap();
    std::fs::create_dir_all(agent_env.user_profile.join(".codex")).unwrap();
    let claude_cfg = agent_env.user_profile.join(".claude.json");
    std::fs::write(
        &claude_cfg,
        r#"{ "mcpServers": { "existing": { "command": "node" } } }"#,
    )
    .unwrap();
    let fake_exe = PathBuf::from(r"C:\Waystone\waystone.exe");
    let enabled_manifests = gw.enabled_manifests();
    connect_agent_with_env(
        AgentKind::ClaudeCode,
        &fake_exe,
        47200,
        AgentTransport::Stdio,
        &cfg,
        &enabled_manifests,
        &agent_env,
    )
    .unwrap();
    for kind in [
        AgentKind::VsCode,
        AgentKind::Antigravity,
        AgentKind::Zed,
        AgentKind::Codex,
        AgentKind::Cline,
    ] {
        connect_agent_with_env(
            kind,
            &fake_exe,
            47200,
            AgentTransport::Http,
            &cfg,
            &enabled_manifests,
            &agent_env,
        )
        .unwrap();
    }
    assert!(PathBuf::from(format!("{}.waystone.bak", claude_cfg.display())).is_file());
    let statuses = detect_all_agents_with_env(&cfg, &agent_env, false);
    assert_eq!(
        statuses
            .iter()
            .find(|s| s.kind == AgentKind::ClaudeCode)
            .unwrap()
            .transport,
        AgentTransport::Stdio
    );
    assert_eq!(
        statuses
            .iter()
            .find(|s| s.kind == AgentKind::Antigravity)
            .unwrap()
            .transport,
        AgentTransport::Http
    );
    disconnect_agent_with_env(AgentKind::ClaudeCode, &agent_env).unwrap();
    let claude_after: Value =
        serde_json::from_str(&std::fs::read_to_string(&claude_cfg).unwrap()).unwrap();
    assert!(claude_after["mcpServers"].get("existing").is_some());
    assert!(claude_after["mcpServers"].get("waystone").is_none());

    // =========================================================================
    // 2. System Endpoints & Protocol Boundary Checks (/health, /app/show, /mcp GET/DELETE, 404 /internal/rpc)
    // =========================================================================
    let health: Value = agent
        .http
        .get(format!("http://{gw_addr}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["status"], "ok");
    assert!(health["indexed_tools"].as_u64().unwrap() >= 9);

    let show_resp = agent
        .http
        .post(format!("http://{gw_addr}/app/show"))
        .send()
        .await
        .unwrap();
    assert_eq!(show_resp.status(), reqwest::StatusCode::OK);
    assert!(show_rx.try_recv().is_ok());

    let mut sse_resp = agent
        .http
        .get(format!("http://{gw_addr}/mcp"))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);
    assert!(sse_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("text/event-stream"));
    gw.notify_plugins_changed();
    let mut sse_collected = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !sse_collected.contains("notifications/tools/list_changed") {
            match sse_resp.chunk().await {
                Ok(Some(chunk)) => sse_collected.push_str(&String::from_utf8_lossy(&chunk)),
                _ => break,
            }
        }
    })
    .await
    .expect("timed out waiting for live SSE tools/list_changed notification");
    assert!(sse_collected.contains("notifications/tools/list_changed"));
    drop(sse_resp);
    assert_eq!(
        agent
            .http
            .get(format!("http://{gw_addr}/mcp"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::OK
    );
    assert_eq!(
        agent
            .http
            .delete(format!("http://{gw_addr}/mcp"))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::NO_CONTENT
    );
    assert_eq!(
        agent
            .http
            .post(format!("http://{gw_addr}/internal/rpc"))
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );

    // =========================================================================
    // 3. JSON-RPC & MCP Streamable HTTP Edge Cases (/mcp)
    // =========================================================================
    let (st, init_val) = agent
        .rpc(
            "initialize",
            json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"mock-agent","version":"1.0"}}),
        )
        .await;
    assert_eq!(st, reqwest::StatusCode::OK);
    assert!(agent.session_id.is_some());
    assert_eq!(init_val["result"]["protocolVersion"], "2025-03-26");

    assert_eq!(
        agent.notify("notifications/initialized", None).await,
        reqwest::StatusCode::ACCEPTED
    );
    assert_eq!(
        agent.notify("notifications/unknown", Some(json!({}))).await,
        reqwest::StatusCode::ACCEPTED
    );

    let (_, ping_val) = agent.rpc("ping", json!({})).await;
    assert_eq!(ping_val["result"], json!({}));

    let (_, unknown_method) = agent.rpc("nonexistent/method", json!({})).await;
    assert_eq!(unknown_method["error"]["code"], -32601);

    let bad_payload = agent
        .http
        .post(format!("http://{gw_addr}/mcp"))
        .json(&json!({"not_jsonrpc": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_payload.status(), reqwest::StatusCode::BAD_REQUEST);
    let bad_json: Value = bad_payload.json().await.unwrap();
    assert_eq!(bad_json["error"]["code"], -32600);

    // Mixed batch: 2 requests + 1 notification -> 2 responses
    let batch_resp = agent
        .http
        .post(format!("http://{gw_addr}/mcp"))
        .header("Mcp-Session-Id", agent.session_id.as_deref().unwrap())
        .json(&json!([
            {"jsonrpc":"2.0","id":10,"method":"ping"},
            {"jsonrpc":"2.0","method":"notifications/initialized"},
            {"jsonrpc":"2.0","id":11,"method":"tools/list"}
        ]))
        .send()
        .await
        .unwrap();
    assert_eq!(batch_resp.status(), reqwest::StatusCode::OK);
    let batch_arr: Value = batch_resp.json().await.unwrap();
    assert_eq!(batch_arr.as_array().unwrap().len(), 2);

    // Notification-only batch -> 202 Accepted
    let notif_batch = agent
        .http
        .post(format!("http://{gw_addr}/mcp"))
        .header("Mcp-Session-Id", agent.session_id.as_deref().unwrap())
        .json(&json!([{"jsonrpc":"2.0","method":"notifications/initialized"}]))
        .send()
        .await
        .unwrap();
    assert_eq!(notif_batch.status(), reqwest::StatusCode::ACCEPTED);

    // Exact 2 meta-tools exposed
    let (_, list_val) = agent.rpc("tools/list", json!({})).await;
    let tool_names: Vec<&str> = list_val["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(tool_names, vec!["search_tools", "call_tool"]);

    // =========================================================================
    // 4. Tool Discovery, Built-ins, Mock Stdio, Mock HTTP/SSE & Edge Cases
    // =========================================================================
    // Limit validation (0 and 51 rejected), plugin filter, include_schema=false
    for bad_lim in [0, 51] {
        let bad_search = agent
            .meta_call(
                "search_tools",
                json!({"query": "echo", "plugin": "mock-stdio", "limit": bad_lim, "include_schema": false}),
            )
            .await;
        assert_eq!(bad_search["isError"], true);
    }
    let search_clamped = agent
        .meta_call(
            "search_tools",
            json!({"query": "echo", "plugin": "mock-stdio", "limit": 1, "include_schema": false}),
        )
        .await;
    let search_obj: Value =
        serde_json::from_str(search_clamped["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(search_obj["count"], 1);
    assert!(search_obj["tools"][0].get("input_schema").is_none());

    // Mock stdio tool: lazy-spawn + DPAPI secret + colon syntax + error paths + crash respawn!
    assert_eq!(gw.running_stdio_count().await, 0);
    let stdio_echo = agent
        .call_tool("mock-stdio__echo", json!({"text": "ping1"}))
        .await;
    assert_eq!(stdio_echo["isError"], false);
    assert_eq!(
        stdio_echo["content"][0]["text"].as_str().unwrap(),
        "stdio:ping1|secret=dpapi-stdio-42"
    );
    assert_eq!(gw.running_stdio_count().await, 1);

    let stdio_colon = agent
        .call_tool("mock-stdio:echo", json!({"text": "colon"}))
        .await;
    assert!(stdio_colon["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("stdio:colon"));

    let stdio_fail = agent.call_tool("mock-stdio__fail_tool", json!({})).await;
    assert_eq!(stdio_fail["isError"], true);

    let stdio_rpc_err = agent
        .call_tool("mock-stdio__protocol_error", json!({}))
        .await;
    assert_eq!(stdio_rpc_err["isError"], true);
    assert!(stdio_rpc_err["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("-32602"));

    // Crash the mock stdio child, then verify Waystone recovers & auto-respawns on next call
    let stdio_crash = agent.call_tool("mock-stdio__crash_now", json!({})).await;
    assert_eq!(stdio_crash["isError"], true);
    let stdio_recovered = agent
        .call_tool("mock-stdio__echo", json!({"text": "after-crash"}))
        .await;
    assert_eq!(stdio_recovered["isError"], false);
    assert_eq!(
        stdio_recovered["content"][0]["text"].as_str().unwrap(),
        "stdio:after-crash|secret=dpapi-stdio-42"
    );

    // Mock HTTP & SSE tools + error paths + 401 unauthorized test
    let http_greet = agent
        .call_tool("mock-http__greet", json!({"name": "Agent"}))
        .await;
    assert_eq!(http_greet["isError"], false);
    assert_eq!(
        http_greet["content"][0]["text"].as_str().unwrap(),
        "hello Agent from mock-http"
    );

    let http_sse = agent
        .call_tool("mock-http__sse_stream", json!({}))
        .await;
    assert_eq!(http_sse["isError"], false);
    assert_eq!(
        http_sse["content"][0]["text"].as_str().unwrap(),
        "from-mock-sse"
    );

    let http_500 = agent
        .call_tool("mock-http__http_error", json!({}))
        .await;
    assert_eq!(http_500["isError"], true);
    assert!(http_500["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("500"));

    // Temporarily swap Bearer secret -> 401 Unauthorized -> restore
    vault
        .set("secret:mock-http:API_TOKEN", "wrong-secret")
        .unwrap();
    let http_401 = agent
        .call_tool("mock-http__greet", json!({"name": "Fail"}))
        .await;
    assert_eq!(http_401["isError"], true);
    assert!(http_401["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("401"));
    vault
        .set("secret:mock-http:API_TOKEN", "test-http-secret")
        .unwrap();

    // Collision shielding: unqualified `ping_collide` errors cleanly; qualified routes to each
    let collide_err = agent.call_tool("ping_collide", json!({})).await;
    assert_eq!(collide_err["isError"], true);
    let collide_msg = collide_err["content"][0]["text"].as_str().unwrap();
    assert!(collide_msg.contains("mock-stdio__ping_collide"));
    assert!(collide_msg.contains("mock-http__ping_collide"));

    let collide_stdio = agent
        .call_tool("mock-stdio__ping_collide", json!({}))
        .await;
    assert_eq!(
        collide_stdio["content"][0]["text"].as_str().unwrap(),
        "from-mock-stdio"
    );

    // Code Mode via /mcp: search_tools returns TS signatures, call_tool({ code }) runs Promise.all
    let ts_search = agent
        .meta_call("search_tools", json!({"query": "greet", "plugin": "mock-http"}))
        .await;
    let ts_obj: Value =
        serde_json::from_str(ts_search["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(ts_obj["tools"][0]["signature"]
        .as_str()
        .unwrap()
        .contains("mock-http__greet"));

    let code_res = agent
        .meta_call(
            "call_tool",
            json!({
                "code": r#"
                    const [s, h] = await Promise.all([
                        call("mock-stdio__echo", { text: "cm" }),
                        call("mock-http__greet", { name: "CodeMode" })
                    ]);
                    return { stdio: s, http: h };
                "#
            }),
        )
        .await;
    assert_eq!(code_res["isError"], false);
    let code_json: Value =
        serde_json::from_str(code_res["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(code_json["stdio"], "stdio:cm|secret=dpapi-stdio-42");
    assert_eq!(code_json["http"], "hello CodeMode from mock-http");

    // Cross-turn session variables via saveVar / getVar across separate /mcp Code Mode calls
    let save_turn = agent
        .meta_call(
            "call_tool",
            json!({
                "code": "await saveVar('cached_greeting', { msg: await call('mock-http__greet', { name: 'Vars' }) }); return 'saved';"
            }),
        )
        .await;
    assert_eq!(save_turn["isError"], false);
    assert_eq!(save_turn["content"][0]["text"].as_str().unwrap(), "saved");

    let read_turn = agent
        .meta_call(
            "call_tool",
            json!({
                "code": "const v = await getVar('cached_greeting'); const keys = await listVars(); return { v, keys };"
            }),
        )
        .await;
    assert_eq!(read_turn["isError"], false);
    let read_json: Value =
        serde_json::from_str(read_turn["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(read_json["v"]["msg"], "hello Vars from mock-http");
    assert_eq!(read_json["keys"], json!(["cached_greeting"]));
    let collide_http = agent.call_tool("mock-http__ping_collide", json!({})).await;
    assert_eq!(
        collide_http["content"][0]["text"].as_str().unwrap(),
        "from-mock-http"
    );

    // Other gateway call_tool edge cases
    assert_eq!(agent.call_tool("", json!({})).await["isError"], true);
    assert_eq!(
        agent.call_tool("no_such_plugin__tool", json!({})).await["isError"],
        true
    );
    assert_eq!(
        agent.meta_call("unknown_meta_tool", json!({})).await["isError"],
        true
    );
    let gitlab_unauth = agent.call_tool("gitlab__list_issues", json!({})).await;
    assert_eq!(gitlab_unauth["isError"], true);
    assert!(gitlab_unauth["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Sign in with Chrome"));

    // Disable mock-stdio and confirm disabled tool call fails + child stops
    gw.set_plugin_enabled("mock-stdio", false).await.unwrap();
    let disabled_call = agent
        .call_tool("mock-stdio__echo", json!({"text": "disabled"}))
        .await;
    assert_eq!(disabled_call["isError"], true);
    assert_eq!(gw.running_stdio_count().await, 0);

    // =========================================================================
    // 5. Skill MCP Meta-Tools & Resources Edge Cases
    // =========================================================================
    // Folder skills start disabled by default; the user enables this one explicitly.
    gw.db().set_skill_available("mock-owner/sidecar-skill", true).unwrap();
    let s_all = agent
        .meta_call("search_tools", json!({"kind": "skills", "limit": 5, "page": 1}))
        .await;
    let s_all_json: Value =
        serde_json::from_str(s_all["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(s_all_json["total"].as_u64().unwrap() >= 1);
    assert_eq!(s_all_json["kind"], "skills");
    assert_eq!(s_all_json["page"], 1);
    assert_eq!(s_all_json["page_size"], 5);
    assert!(s_all_json["has_more"].is_boolean());

    let s_unified = agent
        .meta_call("search_tools", json!({"query": "stripe", "kind": "all"}))
        .await;
    let s_unified_json: Value =
        serde_json::from_str(s_unified["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(s_unified_json["kind"], "all");
    assert!(s_unified_json["skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["qualified_name"] == "stripe/stripe-best-practices"));

    let s_uncat = agent
        .meta_call(
            "search_tools",
            json!({"kind": "skills", "category": "__uncategorized__", "available_only": true, "limit": 5}),
        )
        .await;
    let s_uncat_json: Value =
        serde_json::from_str(s_uncat["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(s_uncat_json["total"], 1);
    assert_eq!(
        s_uncat_json["skills"][0]["qualified_name"],
        "mock-owner/sidecar-skill"
    );

    let g_sidecar = agent
        .meta_call(
            "load_skill",
            json!({"qualifiedName": "mock-owner/sidecar-skill", "include_files": true}),
        )
        .await;
    assert_eq!(g_sidecar["isError"], false);
    let g_sidecar_md = g_sidecar["content"][0]["text"].as_str().unwrap();
    assert!(g_sidecar_md.contains("mock-owner/sidecar-skill"));
    assert!(g_sidecar_md.contains("references/notes.txt"));
    assert!(g_sidecar_md.contains("secret sidecar notes content"));

    let g_missing = agent
        .meta_call("load_skill", json!({"qualified_name": "missing/skill"}))
        .await;
    assert_eq!(g_missing["isError"], true);

    let (_, res_list) = agent.rpc("resources/list", json!({})).await;
    assert!(!res_list["result"]["resources"].as_array().unwrap().is_empty());

    let (_, res_read) = agent
        .rpc(
            "resources/read",
            json!({"uri": "skill://stripe/stripe-best-practices"}),
        )
        .await;
    assert!(res_read["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .to_lowercase()
        .contains("stripe"));

    let (_, res_missing) = agent
        .rpc(
            "resources/read",
            json!({"uri": "skill://missing/does-not-exist"}),
        )
        .await;
    assert_eq!(res_missing["error"]["code"], -32002);

    // =========================================================================
    // 5b. Dynamic MCP Session Management (`add_tool` & `remove_tool` + duplicate guard)
    // =========================================================================
    let attach_res = agent
        .meta_call("add_tool", json!({"name": "mock-attachable"}))
        .await;
    assert_eq!(attach_res["isError"], false);
    assert!(attach_res["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("attached"));

    let custom_http_res = agent
        .meta_call(
            "add_tool",
            json!({
                "name": "Dynamic Mock HTTP",
                "url": format!("http://{mock_http_addr}/mcp"),
                "auth_mode": "bearer",
                "bearer_secret_key": "API_TOKEN",
                "bearer_token": "test-http-secret"
            }),
        )
        .await;
    assert_eq!(custom_http_res["isError"], false);
    assert!(custom_http_res["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("added_and_attached"));

    let dyn_call = agent
        .call_tool("dynamic-mock-http__greet", json!({"name": "Waystone"}))
        .await;
    assert_eq!(dyn_call["isError"], false);
    assert!(dyn_call["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("hello Waystone"));

    let dup_builtin = agent
        .meta_call(
            "add_tool",
            json!({"name": "GitHub", "url": format!("http://{mock_http_addr}/mcp")}),
        )
        .await;
    assert_eq!(dup_builtin["isError"], true);
    assert!(dup_builtin["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("already exists"));

    let detach_builtin = agent
        .meta_call("remove_tool", json!({"name": "mock-attachable"}))
        .await;
    assert_eq!(detach_builtin["isError"], false);

    let remove_custom = agent
        .meta_call(
            "remove_tool",
            json!({"name": "Dynamic Mock HTTP", "delete_custom": true}),
        )
        .await;
    assert_eq!(remove_custom["isError"], false);
    assert!(remove_custom["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("deleted_custom"));

    // =========================================================================
    // 6. All Skill Gateway REST Endpoints & Link Update Edge Cases
    // =========================================================================
    // 6a. GET /api/skills pagination validation, OR tags & sort order
    let bad_page_resp = agent
        .http
        .get(format!(
            "http://{gw_addr}/api/skills?page=0&page_size=500&sort=usage&order=desc"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_page_resp.status(), reqwest::StatusCode::BAD_REQUEST);

    let sorted_list: Value = agent
        .http
        .get(format!(
            "http://{gw_addr}/api/skills?page=1&page_size=100&sort=usage&order=desc"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sorted_list["page"], 1);
    assert_eq!(sorted_list["page_size"], 100);
    // sidecar-skill and timezone-scheduling have usage >= 1 so appear at the top
    assert!(sorted_list["items"][0]["usage_count"].as_u64().unwrap() >= 1);

    let empty_page: Value = agent
        .http
        .get(format!("http://{gw_addr}/api/skills?page=999&page_size=10"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(empty_page["items"].as_array().unwrap().is_empty());

    // 6b. GET /api/skills/{*qualifiedName} normal, URL-encoded %2F, include_content=false, 404
    let encoded_detail: Value = agent
        .http
        .get(format!(
            "http://{gw_addr}/api/skills/mock-owner%2Fsidecar-skill?include_content=false"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(encoded_detail.get("content").is_none());
    assert_eq!(encoded_detail["qualified_name"], "mock-owner/sidecar-skill");

    let detail_404 = agent
        .http
        .get(format!("http://{gw_addr}/api/skills/missing/no-skill"))
        .send()
        .await
        .unwrap();
    assert_eq!(detail_404.status(), reqwest::StatusCode::NOT_FOUND);

    // 6c. GET /api/skills/stats & /owners & /facets
    let stats: Value = agent
        .http
        .get(format!("http://{gw_addr}/api/skills/stats"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(stats["total_invocations"].as_u64().unwrap() >= 2);

    let owners: Value = agent
        .http
        .get(format!("http://{gw_addr}/api/skills/owners"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(owners["owners"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| o["owner"] == "mock-owner"));

    let facets: Value = agent
        .http
        .get(format!(
            "http://{gw_addr}/api/skills/facets?owner=mock-owner&tag=sidecar"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(facets["uncategorized_count"], 1);

    // 6d. POST /api/skills/metadata validation + deduplication + aliases
    assert_eq!(
        agent
            .http
            .post(format!("http://{gw_addr}/api/skills/metadata"))
            .json(&json!({"qualified_names": []}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    let over_100: Vec<String> = (0..101).map(|i| format!("owner/s{i}")).collect();
    assert_eq!(
        agent
            .http
            .post(format!("http://{gw_addr}/api/skills/metadata"))
            .json(&json!({"qualified_names": over_100}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    let blank_meta: Value = agent
        .http
        .post(format!("http://{gw_addr}/api/skills/metadata"))
        .json(&json!({"names": ["   ", ""]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(blank_meta["unique_count"], 1);
    assert_eq!(blank_meta["items"][0]["status"], "missing");

    let batch_meta: Value = agent
        .http
        .post(format!("http://{gw_addr}/api/skills/metadata"))
        .json(&json!({"qualifiedNames": ["mock-owner/sidecar-skill", "mock-owner/sidecar-skill", "ghost/skill"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(batch_meta["requested_count"], 3);
    assert_eq!(batch_meta["unique_count"], 2);
    let batch_items = batch_meta["items"].as_array().unwrap();
    assert_eq!(batch_items.len(), 2);
    assert_eq!(batch_items[0]["qualified_name"], "mock-owner/sidecar-skill");
    assert_eq!(batch_items[0]["status"], "ok");
    assert!(batch_items[0]["metadata"].get("files").is_none());
    assert!(batch_items[0]["metadata"].get("usage_count").is_none());
    assert_eq!(batch_items[1]["qualified_name"], "ghost/skill");
    assert_eq!(batch_items[1]["status"], "missing");

    // 6e. POST /api/skills/links & POST /api/skills/update (400 empty, 400 404, 200 v1, 304, 200 v2)
    assert_eq!(
        agent
            .http
            .post(format!("http://{gw_addr}/api/skills/links"))
            .json(&json!({"url": ""}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );
    assert_eq!(
        agent
            .http
            .post(format!("http://{gw_addr}/api/skills/links"))
            .json(&json!({"url": format!("http://{mock_link_addr}/skills/missing/SKILL.md")}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );

    let add_link: Value = agent
        .http
        .post(format!("http://{gw_addr}/api/skills/links"))
        .json(&json!({"url": format!("http://{mock_link_addr}/skills/dynamic/SKILL.md")}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(add_link["count"], 1);
    assert_eq!(
        add_link["synced_skills"],
        json!(["mock-owner/dynamic-linked"])
    );

    let unchanged: Value = agent
        .http
        .post(format!("http://{gw_addr}/api/skills/update"))
        .json(&json!({"qualifiedName": "mock-owner/dynamic-linked"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unchanged["status"], "unchanged");

    *mock_link_state.version.lock().unwrap() = 2;
    let updated_all: Value = agent
        .http
        .post(format!("http://{gw_addr}/api/skills/update"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(updated_all["updated"].as_u64().unwrap() >= 1);
    assert!(updated_all["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["qualified_name"] == "mock-owner/dynamic-linked" && r["status"] == "updated"));

    let dyn_v2: Value = agent
        .http
        .get(format!(
            "http://{gw_addr}/api/skills/mock-owner/dynamic-linked?include_content=true"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(dyn_v2["content"].as_str().unwrap().contains("Body content v2."));

    assert_eq!(
        agent
            .http
            .post(format!("http://{gw_addr}/api/skills/update"))
            .json(&json!({"qualified_name": "does/not-exist"}))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );

    // =========================================================================
    // 7. OAuth Callback Edge Cases (GET /oauth/callback)
    // =========================================================================
    let oauth_err = agent
        .http
        .get(format!(
            "http://{gw_addr}/oauth/callback?error=access_denied&error_description=denied"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(oauth_err.status(), reqwest::StatusCode::BAD_REQUEST);

    let oauth_missing = agent
        .http
        .get(format!("http://{gw_addr}/oauth/callback"))
        .send()
        .await
        .unwrap();
    assert_eq!(oauth_missing.status(), reqwest::StatusCode::BAD_REQUEST);

    let oauth_bad_state = agent
        .http
        .get(format!(
            "http://{gw_addr}/oauth/callback?code=abc&state=nonexistent"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(oauth_bad_state.status(), reqwest::StatusCode::BAD_REQUEST);

    // Clean shutdown of any child processes
    gw.shutdown_all().await;
    let _ = temp;
}
