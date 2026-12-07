use anyhow::{Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

use crate::protocol::{JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef};

const MCP_PROTOCOL_V2026: &str = "2026-07-28";

/// One selectable option from an MCP form elicitation challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElicitationOption {
    pub value: String,
    pub label: String,
}

/// Server-driven MCP form elicitation challenge returned via `resultType: "input_required"`.
#[derive(Debug, Clone)]
pub struct ElicitationChallenge {
    pub request_key: String,
    pub field_name: String,
    pub message: String,
    pub question: String,
    pub options: Vec<ElicitationOption>,
    pub request_state: String,
}

/// User decision submitted in response to an `ElicitationChallenge`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElicitationDecision {
    Selected(String),
    Cancel,
}

/// Returns `true` when `url` targets a Google Workspace stateless `/mcp/v1` (or People) endpoint.
pub fn is_google_workspace_mcp_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_lc = host.to_ascii_lowercase();
    host_lc.ends_with("mcp.googleapis.com") || host_lc == "people.googleapis.com"
}

fn google_workspace_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MCP_PROTOCOL_V2026,
        "io.modelcontextprotocol/clientInfo": {
            "name": "Waystone",
            "version": "0.1.0"
        },
        "io.modelcontextprotocol/clientCapabilities": {
            "elicitation": { "form": {} }
        }
    })
}

fn encode_header_value(v: &str) -> String {
    if v.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        v.to_string()
    } else {
        use base64::Engine;
        format!(
            "=?base64?{}?=",
            base64::engine::general_purpose::STANDARD.encode(v.as_bytes())
        )
    }
}

/// SEP-2243 routing headers (`Mcp-Method`, `Mcp-Name`) mirrored from the JSON-RPC body.
fn mcp_routing_headers(method: &str, params: Option<&Value>) -> Vec<(&'static str, String)> {
    let mut out = vec![("Mcp-Method", encode_header_value(method))];
    let name = match method {
        "tools/call" | "prompts/get" => params.and_then(|p| p.get("name")).and_then(|v| v.as_str()),
        "resources/read" | "resources/subscribe" | "resources/unsubscribe" => {
            params.and_then(|p| p.get("uri")).and_then(|v| v.as_str())
        }
        _ => None,
    };
    if let Some(n) = name {
        out.push(("Mcp-Name", encode_header_value(n)));
    }
    out
}

/// Parses a stateless `2026-07-28` `input_required` result containing an `elicitation/create` form prompt.
pub fn parse_elicitation_challenge(result: &Value) -> Option<ElicitationChallenge> {
    if result.get("resultType").and_then(|v| v.as_str()) != Some("input_required") {
        return None;
    }
    let request_state = result
        .get("requestState")
        .and_then(|v| v.as_str())?
        .to_string();
    let input_requests = result.get("inputRequests").and_then(|v| v.as_object())?;

    let (request_key, req_obj) = input_requests
        .get("approval_choice")
        .map(|v| ("approval_choice".to_string(), v))
        .or_else(|| {
            input_requests
                .iter()
                .find(|(_, v)| {
                    v.get("method").and_then(|m| m.as_str()) == Some("elicitation/create")
                        && v.get("params")
                            .and_then(|p| p.get("mode"))
                            .and_then(|m| m.as_str())
                            == Some("form")
                })
                .map(|(k, v)| (k.clone(), v))
        })?;

    if req_obj.get("method").and_then(|m| m.as_str()) != Some("elicitation/create") {
        return None;
    }
    let params = req_obj.get("params")?;
    if params.get("mode").and_then(|m| m.as_str()) != Some("form") {
        return None;
    }

    let message = params
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let props = params
        .get("requestedSchema")
        .and_then(|s| s.get("properties"))
        .and_then(|p| p.as_object());

    let (field_name, prop_val) = props
        .and_then(|p| {
            p.get("approval_choice")
                .map(|v| ("approval_choice".to_string(), Some(v)))
                .or_else(|| p.iter().next().map(|(k, v)| (k.clone(), Some(v))))
        })
        .unwrap_or_else(|| (request_key.clone(), None));

    let question = prop_val
        .and_then(|p| p.get("title"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Allow this action?")
        .to_string();

    let mut options = Vec::new();
    if let Some(prop) = prop_val {
        if let Some(enum_vals) = prop.get("enum").and_then(|v| v.as_array()) {
            let enum_names = prop.get("enumNames").and_then(|v| v.as_array());
            for (idx, val) in enum_vals.iter().enumerate() {
                if let Some(raw) = val.as_str() {
                    let label = enum_names
                        .and_then(|names| names.get(idx))
                        .and_then(|v| v.as_str())
                        .unwrap_or(raw)
                        .to_string();
                    options.push(ElicitationOption {
                        value: raw.to_string(),
                        label,
                    });
                }
            }
        } else if let Some(one_of) = prop.get("oneOf").and_then(|v| v.as_array()) {
            for entry in one_of {
                if let Some(raw) = entry.get("const").and_then(|v| v.as_str()) {
                    let label = entry
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or(raw)
                        .to_string();
                    options.push(ElicitationOption {
                        value: raw.to_string(),
                        label,
                    });
                }
            }
        }
    }

    if options.is_empty() {
        options.push(ElicitationOption {
            value: "ALLOW_ONCE".into(),
            label: "Allow once".into(),
        });
        options.push(ElicitationOption {
            value: "DENY_ONCE".into(),
            label: "Don't allow".into(),
        });
    }

    Some(ElicitationChallenge {
        request_key,
        field_name,
        message,
        question,
        options,
        request_state,
    })
}

/// Outbound HTTP authentication credential for a remote MCP server.
#[derive(Debug, Clone)]
pub enum HttpAuth {
    Bearer(String),
    Header { name: String, value: String },
}

/// Streamable HTTP / SSE MCP client supporting optional Bearer/header authentication, session reuse,
/// and `2026-07-28` stateless Multi Round-Trip form elicitation.
pub struct HttpMcpClient {
    http: reqwest::Client,
    next_id: AtomicU64,
    sessions: AsyncMutex<HashMap<String, String>>,
}

impl Default for HttpMcpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpMcpClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(45))
            .user_agent("Waystone/0.1")
            .build()
            .unwrap_or_default();
        Self {
            http,
            next_id: AtomicU64::new(1),
            sessions: AsyncMutex::new(HashMap::new()),
        }
    }

    fn apply_auth(
        builder: reqwest::RequestBuilder,
        auth: Option<&HttpAuth>,
    ) -> reqwest::RequestBuilder {
        match auth {
            Some(HttpAuth::Bearer(tok)) => builder.bearer_auth(tok),
            Some(HttpAuth::Header { name, value }) => builder.header(name.as_str(), value.as_str()),
            None => builder,
        }
    }

    fn session_key(url: &str, auth: Option<&HttpAuth>) -> String {
        let mut h = Sha256::new();
        h.update(url.as_bytes());
        h.update(b"\0");
        match auth {
            Some(HttpAuth::Bearer(tok)) => {
                h.update(b"bearer:");
                h.update(tok.as_bytes());
            }
            Some(HttpAuth::Header { name, value }) => {
                h.update(b"header:");
                h.update(name.as_bytes());
                h.update(b":");
                h.update(value.as_bytes());
            }
            None => {}
        }
        format!("{:x}", h.finalize())
    }

    async fn get_or_init_session(&self, url: &str, auth: Option<&HttpAuth>) -> Option<String> {
        let key = Self::session_key(url, auth);
        if let Some(existing) = self.sessions.lock().await.get(&key).cloned() {
            return Some(existing);
        }
        let sid = self.initialize(url, auth).await.ok().flatten();
        if let Some(ref s) = sid {
            let mut guard = self.sessions.lock().await;
            if guard.len() >= 64 {
                guard.clear();
            }
            guard.insert(key, s.clone());
        }
        sid
    }

    pub(crate) async fn invalidate_session(&self, url: &str, auth: Option<&HttpAuth>) {
        let key = Self::session_key(url, auth);
        self.sessions.lock().await.remove(&key);
    }

    pub async fn list_tools(&self, url: &str, auth: Option<&HttpAuth>) -> Result<Vec<McpToolDef>> {
        self.list_tools_with_lang(url, auth, None).await
    }

    pub async fn list_tools_with_lang(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        accept_language: Option<&str>,
    ) -> Result<Vec<McpToolDef>> {
        let res = if is_google_workspace_mcp_url(url) {
            self.rpc(
                url,
                auth,
                None,
                "tools/list",
                Some(json!({ "_meta": google_workspace_meta() })),
                true,
                accept_language,
            )
            .await?
        } else {
            self.rpc_with_session(url, auth, "tools/list", Some(json!({})), false, accept_language)
                .await?
        };
        let tools_val = res.get("tools").cloned().unwrap_or_else(|| json!([]));
        let tools: Vec<McpToolDef> = serde_json::from_value(tools_val)?;
        Ok(tools)
    }

    pub async fn call_tool(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        tool_name: &str,
        arguments: Value,
    ) -> Result<McpCallToolResult> {
        self.call_tool_with_elicitation(url, auth, tool_name, arguments, None, |_| async {
            ElicitationDecision::Cancel
        })
        .await
    }

    pub async fn call_tool_with_elicitation<F, Fut>(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        tool_name: &str,
        arguments: Value,
        accept_language: Option<&str>,
        mut on_elicitation: F,
    ) -> Result<McpCallToolResult>
    where
        F: FnMut(ElicitationChallenge) -> Fut,
        Fut: Future<Output = ElicitationDecision>,
    {
        let is_google_ws = is_google_workspace_mcp_url(url);
        let mut pending_response: Option<(String, String, String, ElicitationDecision)> = None;

        for _attempt in 0..3 {
            let mut params = json!({
                "name": tool_name,
                "arguments": arguments.clone(),
            });
            let use_v2026 = is_google_ws || pending_response.is_some();
            if use_v2026 {
                params["_meta"] = google_workspace_meta();
            }
            if let Some((req_state, req_key, field_name, decision)) = pending_response.take() {
                params["requestState"] = Value::String(req_state);
                let resp_entry = match decision {
                    ElicitationDecision::Selected(val) => json!({
                        "action": "accept",
                        "content": { field_name: val }
                    }),
                    ElicitationDecision::Cancel => json!({
                        "action": "cancel"
                    }),
                };
                params["inputResponses"] = json!({ req_key: resp_entry });
            }

            let res = if is_google_ws {
                self.rpc(
                    url,
                    auth,
                    None,
                    "tools/call",
                    Some(params),
                    true,
                    accept_language,
                )
                .await?
            } else {
                self.rpc_with_session(
                    url,
                    auth,
                    "tools/call",
                    Some(params),
                    use_v2026,
                    accept_language,
                )
                .await?
            };

            if let Some(challenge) = parse_elicitation_challenge(&res) {
                let decision = on_elicitation(challenge.clone()).await;
                pending_response = Some((
                    challenge.request_state,
                    challenge.request_key,
                    challenge.field_name,
                    decision,
                ));
                continue;
            }

            let parsed: McpCallToolResult = serde_json::from_value(res)?;
            return Ok(parsed);
        }

        anyhow::bail!("Tool call `{tool_name}` exceeded maximum elicitation round-trips")
    }

    async fn rpc_with_session(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        method: &str,
        params: Option<Value>,
        stateless_v2026: bool,
        accept_language: Option<&str>,
    ) -> Result<Value> {
        let session = self.get_or_init_session(url, auth).await;
        match self
            .rpc(
                url,
                auth,
                session.as_deref(),
                method,
                params.clone(),
                stateless_v2026,
                accept_language,
            )
            .await
        {
            Ok(v) => Ok(v),
            Err(err) => {
                let msg = err.to_string();
                let should_reinit = session.is_some()
                    && (msg.contains("Remote MCP HTTP 404") || msg.contains("Remote MCP HTTP 400"));
                if !should_reinit {
                    return Err(err);
                }
                self.invalidate_session(url, auth).await;
                let fresh = self.get_or_init_session(url, auth).await;
                self.rpc(
                    url,
                    auth,
                    fresh.as_deref(),
                    method,
                    params,
                    stateless_v2026,
                    accept_language,
                )
                .await
            }
        }
    }

    async fn initialize(&self, url: &str, auth: Option<&HttpAuth>) -> Result<Option<String>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: "initialize".into(),
            params: Some(json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {
                    "elicitation": { "form": {} }
                },
                "clientInfo": { "name": "Waystone", "version": "0.1.0" }
            })),
        };
        let builder = Self::apply_auth(
            self.http
                .post(url)
                .header("Accept", "application/json, text/event-stream")
                .header("Mcp-Method", "initialize")
                .json(&req),
            auth,
        );
        let resp = builder.send().await?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!("401 Unauthorized from remote MCP server");
        }
        let session_id = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);

        // Best-effort MCP `notifications/initialized` handshake (required by some strict Streamable HTTP servers).
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        let mut notif_builder = Self::apply_auth(
            self.http
                .post(url)
                .header("Accept", "application/json, text/event-stream")
                .header("Mcp-Method", "notifications/initialized")
                .json(&notif),
            auth,
        );
        if let Some(ref sid) = session_id {
            notif_builder = notif_builder.header("Mcp-Session-Id", sid);
        }
        let _ = notif_builder.send().await;

        Ok(session_id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn rpc(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        session_id: Option<&str>,
        method: &str,
        params: Option<Value>,
        stateless_v2026: bool,
        accept_language: Option<&str>,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: method.into(),
            params,
        };

        let mut builder = Self::apply_auth(
            self.http
                .post(url)
                .header("Accept", "application/json, text/event-stream")
                .json(&req),
            auth,
        );
        for (name, value) in mcp_routing_headers(method, req.params.as_ref()) {
            builder = builder.header(name, value);
        }
        if stateless_v2026 {
            builder = builder.header("MCP-Protocol-Version", MCP_PROTOCOL_V2026);
        }
        if let Some(lang) = accept_language {
            builder = builder.header("Accept-Language", lang);
        }
        if let Some(sid) = session_id {
            builder = builder.header("Mcp-Session-Id", sid);
        }

        let resp = builder
            .send()
            .await
            .with_context(|| format!("Failed connecting to remote MCP `{url}`"))?;

        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!("401 Unauthorized — OAuth login required");
        }
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            anyhow::bail!("Remote MCP HTTP {status}: {body}");
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let body = resp.text().await?;

        let rpc_resp: JsonRpcResponse = if content_type.contains("text/event-stream")
            || body.trim_start().starts_with("event:")
            || body.trim_start().starts_with("data:")
        {
            parse_sse_json_rpc(&body)?
        } else {
            serde_json::from_str(&body).context("Invalid JSON-RPC response from remote MCP")?
        };

        if let Some(err) = rpc_resp.error {
            anyhow::bail!("Remote MCP error {}: {}", err.code, err.message);
        }
        Ok(rpc_resp.result.unwrap_or(Value::Null))
    }
}

fn parse_sse_json_rpc(sse: &str) -> Result<JsonRpcResponse> {
    let mut last_resp = None;
    for line in sse.lines() {
        let trimmed = line.trim();
        if let Some(data) = trimmed.strip_prefix("data:") {
            let json_str = data.trim();
            if json_str.is_empty() || json_str == "[DONE]" {
                continue;
            }
            if let Ok(parsed) = serde_json::from_str::<JsonRpcResponse>(json_str) {
                last_resp = Some(parsed);
            }
        }
    }
    last_resp.context("No JSON-RPC payload found in SSE stream")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::{Json, Router};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[derive(Clone)]
    struct MockState {
        init_count: Arc<AtomicUsize>,
        expire_next: Arc<std::sync::atomic::AtomicBool>,
    }

    #[tokio::test]
    async fn caches_http_session_id_and_retries_once_on_expired_session() {
        async fn mcp_handler(
            State(st): State<MockState>,
            headers: HeaderMap,
            Json(req): Json<Value>,
        ) -> impl IntoResponse {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
            match method {
                "initialize" => {
                    let n = st.init_count.fetch_add(1, Ordering::SeqCst) + 1;
                    let mut resp = (
                        StatusCode::OK,
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} }
                            }
                        })),
                    )
                        .into_response();
                    resp.headers_mut().insert(
                        "mcp-session-id",
                        format!("sess-{n}").parse().unwrap(),
                    );
                    resp
                }
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                "tools/call" => {
                    if st.expire_next.swap(false, Ordering::SeqCst) {
                        return (StatusCode::NOT_FOUND, "Session expired").into_response();
                    }
                    let sid = headers
                        .get("mcp-session-id")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    (
                        StatusCode::OK,
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": format!("ok:{sid}") }],
                                "isError": false
                            }
                        })),
                    )
                        .into_response()
                }
                _ => StatusCode::BAD_REQUEST.into_response(),
            }
        }

        let st = MockState {
            init_count: Arc::new(AtomicUsize::new(0)),
            expire_next: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let app = Router::new()
            .route("/mcp", post(mcp_handler))
            .with_state(st.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let url = format!("http://{addr}/mcp");

        let bearer_auth = HttpAuth::Bearer("tok".into());
        let r1 = client
            .call_tool(&url, Some(&bearer_auth), "ping", json!({}))
            .await
            .unwrap();
        let r2 = client
            .call_tool(&url, Some(&bearer_auth), "ping", json!({}))
            .await
            .unwrap();
        assert_eq!(r1.content[0].text.as_deref(), Some("ok:sess-1"));
        assert_eq!(r2.content[0].text.as_deref(), Some("ok:sess-1"));
        assert_eq!(st.init_count.load(Ordering::SeqCst), 1);

        // Expire current session -> client automatically re-initializes and retries cleanly
        st.expire_next.store(true, Ordering::SeqCst);
        let r3 = client
            .call_tool(&url, Some(&bearer_auth), "ping", json!({}))
            .await
            .unwrap();
        assert_eq!(r3.content[0].text.as_deref(), Some("ok:sess-2"));
        assert_eq!(st.init_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn custom_header_auth_is_sent_on_rpc_requests() {
        async fn header_handler(headers: HeaderMap, Json(req): Json<Value>) -> impl IntoResponse {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
            if headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()) != Some("test-api-key") {
                return (StatusCode::FORBIDDEN, "Missing X-Goog-Api-Key").into_response();
            }
            match method {
                "initialize" => (
                    StatusCode::OK,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": "2025-03-26", "capabilities": { "tools": {} } }
                    })),
                )
                    .into_response(),
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                "tools/list" => (
                    StatusCode::OK,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "tools": [{ "name": "search_documents", "description": "Search docs", "inputSchema": { "type": "object" } }]
                        }
                    })),
                )
                    .into_response(),
                _ => StatusCode::BAD_REQUEST.into_response(),
            }
        }

        let app = Router::new().route("/mcp", post(header_handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let auth = HttpAuth::Header {
            name: "X-Goog-Api-Key".into(),
            value: "test-api-key".into(),
        };
        let tools = client
            .list_tools(&format!("http://{addr}/mcp"), Some(&auth))
            .await
            .unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "search_documents");
    }

    #[test]
    fn routing_headers_mirror_method_and_name() {
        let h = mcp_routing_headers("tools/list", Some(&json!({})));
        assert_eq!(h, vec![("Mcp-Method", "tools/list".to_string())]);
        let h = mcp_routing_headers("tools/call", Some(&json!({"name": "t1"})));
        assert_eq!(h[1], ("Mcp-Name", "t1".to_string()));
        let h = mcp_routing_headers("resources/read", Some(&json!({"uri": "file:///a"})));
        assert_eq!(h[1], ("Mcp-Name", "file:///a".to_string()));
    }

    #[tokio::test]
    async fn requests_send_matching_mcp_method_and_name_headers() {
        async fn handler(headers: HeaderMap, Json(req): Json<Value>) -> impl IntoResponse {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
            let hm = headers.get("mcp-method").and_then(|v| v.to_str().ok());
            let mismatch = || {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32020,"message":"Header mismatch"}})),
                )
                    .into_response()
            };
            if hm != Some(method) {
                return mismatch();
            }
            if method == "tools/call" {
                let n = req["params"]["name"].as_str();
                if headers.get("mcp-name").and_then(|v| v.to_str().ok()) != n {
                    return mismatch();
                }
            }
            match method {
                "initialize" => Json(json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-03-26","capabilities":{}}})).into_response(),
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                "tools/list" => Json(json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"a","description":"d","inputSchema":{"type":"object"}}]}})).into_response(),
                "tools/call" => Json(json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"ok"}],"isError":false}})).into_response(),
                _ => StatusCode::BAD_REQUEST.into_response(),
            }
        }
        let app = Router::new().route("/mcp", post(handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = HttpMcpClient::new();
        let url = format!("http://{addr}/mcp");
        assert_eq!(client.list_tools(&url, None).await.unwrap().len(), 1);
        let r = client.call_tool(&url, None, "a", json!({})).await.unwrap();
        assert_eq!(r.content[0].text.as_deref(), Some("ok"));
    }

    #[test]
    fn detects_google_workspace_mcp_urls() {
        assert!(is_google_workspace_mcp_url("https://gmailmcp.googleapis.com/mcp/v1"));
        assert!(is_google_workspace_mcp_url("https://drivemcp.googleapis.com/mcp/v1"));
        assert!(is_google_workspace_mcp_url("https://people.googleapis.com/mcp/v1"));
        assert!(!is_google_workspace_mcp_url("https://api.githubcopilot.com/mcp/"));
        assert!(!is_google_workspace_mcp_url("not-a-url"));
    }

    #[tokio::test]
    async fn google_workspace_elicitation_accept_flow_sends_meta_and_retries_with_binding() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_srv = Arc::clone(&calls);

        let handler = move |headers: HeaderMap, Json(req): Json<Value>| {
            let calls = Arc::clone(&calls_srv);
            async move {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                match method {
                    "initialize" => {
                        let caps = &req["params"]["capabilities"];
                        assert_eq!(caps["elicitation"]["form"], json!({}));
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "protocolVersion": "2026-07-28", "capabilities": { "tools": {} } }
                        }))
                        .into_response()
                    }
                    "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                    "tools/call" => {
                        let params = req.get("params").cloned().unwrap_or(Value::Null);
                        assert_eq!(
                            headers.get("accept-language").and_then(|v| v.to_str().ok()),
                            Some("en-US, en;q=0.9")
                        );
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            assert!(params.get("requestState").is_none());
                            assert!(params.get("inputResponses").is_none());
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "resultType": "input_required",
                                    "inputRequests": {
                                        "approval_choice": {
                                            "method": "elicitation/create",
                                            "params": {
                                                "mode": "form",
                                                "message": "Send email to **alice@example.com**",
                                                "requestedSchema": {
                                                    "type": "object",
                                                    "required": ["approval_choice"],
                                                    "properties": {
                                                        "approval_choice": {
                                                            "type": "string",
                                                            "title": "Allow Waystone to send this email?",
                                                            "enum": ["ALLOW_ONCE", "ALLOW_AUDIENCE_ALWAYS", "DENY_ONCE"],
                                                            "enumNames": ["Allow once", "Always allow for these recipients", "Don't allow"]
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    "requestState": "{\"elicitationId\":\"el-1\",\"requestBinding\":\"sig-1\"}"
                                }
                            }))
                            .into_response()
                        } else {
                            assert_eq!(
                                headers
                                    .get("mcp-protocol-version")
                                    .and_then(|v| v.to_str().ok()),
                                Some("2026-07-28")
                            );
                            let meta = params.get("_meta").cloned().unwrap_or(Value::Null);
                            assert_eq!(meta["io.modelcontextprotocol/protocolVersion"], "2026-07-28");
                            assert_eq!(
                                meta["io.modelcontextprotocol/clientCapabilities"]["elicitation"]["form"],
                                json!({})
                            );
                            assert_eq!(params["name"], "send_message");
                            assert_eq!(params["arguments"]["to"], json!(["alice@example.com"]));
                            assert_eq!(
                                params["requestState"],
                                "{\"elicitationId\":\"el-1\",\"requestBinding\":\"sig-1\"}"
                            );
                            assert_eq!(
                                params["inputResponses"]["approval_choice"],
                                json!({
                                    "action": "accept",
                                    "content": { "approval_choice": "ALLOW_ONCE" }
                                })
                            );
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "resultType": "complete",
                                    "content": [{ "type": "text", "text": "sent:msg-1" }],
                                    "isError": false
                                }
                            }))
                            .into_response()
                        }
                    }
                    _ => StatusCode::BAD_REQUEST.into_response(),
                }
            }
        };

        let app = Router::new().route("/mcp/v1", post(handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let res = client
            .call_tool_with_elicitation(
                &format!("http://{addr}/mcp/v1"),
                None,
                "send_message",
                json!({ "to": ["alice@example.com"] }),
                Some("en-US, en;q=0.9"),
                |challenge| async move {
                    assert_eq!(challenge.question, "Allow Waystone to send this email?");
                    assert_eq!(challenge.options.len(), 3);
                    assert_eq!(challenge.options[1].label, "Always allow for these recipients");
                    ElicitationDecision::Selected(challenge.options[0].value.clone())
                },
            )
            .await
            .unwrap();

        assert!(!res.is_error);
        assert_eq!(res.content[0].text.as_deref(), Some("sent:msg-1"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn google_workspace_elicitation_cancel_and_oneof_fallback() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_srv = Arc::clone(&calls);

        let handler = move |Json(req): Json<Value>| {
            let calls = Arc::clone(&calls_srv);
            async move {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                match method {
                    "initialize" => Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": "2026-07-28", "capabilities": { "tools": {} } }
                    }))
                    .into_response(),
                    "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                    "tools/call" => {
                        let params = req.get("params").cloned().unwrap_or(Value::Null);
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "resultType": "input_required",
                                    "inputRequests": {
                                        "approval_choice": {
                                            "method": "elicitation/create",
                                            "params": {
                                                "mode": "form",
                                                "message": "Trash file `report.pdf`?",
                                                "requestedSchema": {
                                                    "type": "object",
                                                    "properties": {
                                                        "approval_choice": {
                                                            "type": "string",
                                                            "title": "Confirm trashing?",
                                                            "oneOf": [
                                                                { "const": "ALLOW_ONCE", "title": "Trash file" },
                                                                { "const": "DENY_ONCE", "title": "Keep file" }
                                                            ]
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    "requestState": "state-2"
                                }
                            }))
                            .into_response()
                        } else {
                            assert_eq!(params["requestState"], "state-2");
                            assert_eq!(
                                params["inputResponses"]["approval_choice"],
                                json!({ "action": "cancel" })
                            );
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "resultType": "complete",
                                    "isError": true,
                                    "content": [{ "type": "text", "text": "Action canceled." }]
                                }
                            }))
                            .into_response()
                        }
                    }
                    _ => StatusCode::BAD_REQUEST.into_response(),
                }
            }
        };

        let app = Router::new().route("/mcp/v1", post(handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let res = client
            .call_tool_with_elicitation(
                &format!("http://{addr}/mcp/v1"),
                None,
                "trash_file",
                json!({ "fileId": "f1" }),
                None,
                |challenge| async move {
                    assert_eq!(challenge.options.len(), 2);
                    assert_eq!(challenge.options[0].label, "Trash file");
                    assert_eq!(challenge.options[1].value, "DENY_ONCE");
                    ElicitationDecision::Cancel
                },
            )
            .await
            .unwrap();

        assert!(res.is_error);
        assert_eq!(res.content[0].text.as_deref(), Some("Action canceled."));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
