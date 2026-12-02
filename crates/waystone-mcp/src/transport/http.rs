use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::protocol::{JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef};

/// Streamable HTTP / SSE MCP client supporting optional Bearer authentication.
pub struct HttpMcpClient {
    http: reqwest::Client,
    next_id: AtomicU64,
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
        }
    }

    pub async fn list_tools(&self, url: &str, bearer: Option<&str>) -> Result<Vec<McpToolDef>> {
        let session = self.initialize(url, bearer).await.ok().flatten();
        let res = self
            .rpc(url, bearer, session.as_deref(), "tools/list", Some(json!({})))
            .await?;
        let tools_val = res.get("tools").cloned().unwrap_or_else(|| json!([]));
        let tools: Vec<McpToolDef> = serde_json::from_value(tools_val)?;
        Ok(tools)
    }

    pub async fn call_tool(
        &self,
        url: &str,
        bearer: Option<&str>,
        tool_name: &str,
        arguments: Value,
    ) -> Result<McpCallToolResult> {
        let session = self.initialize(url, bearer).await.ok().flatten();
        let res = self
            .rpc(
                url,
                bearer,
                session.as_deref(),
                "tools/call",
                Some(json!({ "name": tool_name, "arguments": arguments })),
            )
            .await?;
        let parsed: McpCallToolResult = serde_json::from_value(res)?;
        Ok(parsed)
    }

    async fn initialize(&self, url: &str, bearer: Option<&str>) -> Result<Option<String>> {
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
        let mut builder = self
            .http
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .json(&req);
        if let Some(tok) = bearer {
            builder = builder.bearer_auth(tok);
        }
        let resp = builder.send().await?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            anyhow::bail!("401 Unauthorized from remote MCP server");
        }
        let session_id = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        Ok(session_id)
    }

    async fn rpc(
        &self,
        url: &str,
        bearer: Option<&str>,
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

        let mut builder = self
            .http
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .json(&req);
        if let Some(tok) = bearer {
            builder = builder.bearer_auth(tok);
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
