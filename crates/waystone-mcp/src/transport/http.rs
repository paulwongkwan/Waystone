use anyhow::{Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

use crate::protocol::{JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef};

/// Outbound HTTP authentication credential for a remote MCP server.
#[derive(Debug, Clone)]
pub enum HttpAuth {
    Bearer(String),
    Header { name: String, value: String },
}

/// Streamable HTTP / SSE MCP client supporting optional Bearer/header authentication and session reuse.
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
            self.sessions.lock().await.insert(key, s.clone());
        }
        sid
    }

    async fn invalidate_session(&self, url: &str, auth: Option<&HttpAuth>) {
        let key = Self::session_key(url, auth);
        self.sessions.lock().await.remove(&key);
    }

    pub async fn list_tools(&self, url: &str, auth: Option<&HttpAuth>) -> Result<Vec<McpToolDef>> {
        let res = self
            .rpc_with_session(url, auth, "tools/list", Some(json!({})))
            .await?;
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
        let res = self
            .rpc_with_session(
                url,
                auth,
                "tools/call",
                Some(json!({ "name": tool_name, "arguments": arguments })),
            )
            .await?;
        let parsed: McpCallToolResult = serde_json::from_value(res)?;
        Ok(parsed)
    }

    async fn rpc_with_session(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value> {
        let session = self.get_or_init_session(url, auth).await;
        match self
            .rpc(url, auth, session.as_deref(), method, params.clone())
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
                self.rpc(url, auth, fresh.as_deref(), method, params).await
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
                "capabilities": {},
                "clientInfo": { "name": "Waystone", "version": "0.1.0" }
            })),
        };
        let builder = Self::apply_auth(
            self.http
                .post(url)
                .header("Accept", "application/json, text/event-stream")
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
                .json(&notif),
            auth,
        );
        if let Some(ref sid) = session_id {
            notif_builder = notif_builder.header("Mcp-Session-Id", sid);
        }
        let _ = notif_builder.send().await;

        Ok(session_id)
    }

    async fn rpc(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        session_id: Option<&str>,
        method: &str,
        params: Option<Value>,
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
}
