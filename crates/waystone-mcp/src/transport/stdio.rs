use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;

use crate::job::{spawn_hidden_stdio, WindowsJobObject};
use crate::protocol::{JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef};

/// Async JSON-RPC 2.0 stdio transport for a single lazy-spawned MCP child process.
pub struct StdioClient {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
    next_id: AtomicU64,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

impl StdioClient {
    pub async fn spawn_and_initialize(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        job: Option<&WindowsJobObject>,
    ) -> Result<Self> {
        let mut child = spawn_hidden_stdio(command, args, env, job)?;
        let stdin = child.stdin.take().context("Missing child stdin")?;
        let stdout = child.stdout.take().context("Missing child stdout")?;
        let stderr = child.stderr.take();

        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(50)));
        if let Some(err_stream) = stderr {
            let buf = stderr_tail.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_stream).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    let mut guard = buf.lock().await;
                    if guard.len() >= 50 {
                        guard.pop_front();
                    }
                    guard.push_back(line);
                }
            });
        }

        let client = Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(BufReader::new(stdout)),
            next_id: AtomicU64::new(1),
            stderr_tail,
        };

        let _ = client
            .request(
                "initialize",
                Some(json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "Waystone", "version": "0.1.0" }
                })),
            )
            .await?;

        client
            .notify("notifications/initialized", Some(json!({})))
            .await?;

        Ok(client)
    }

    pub async fn list_tools(&self) -> Result<Vec<McpToolDef>> {
        let res = self.request("tools/list", Some(json!({}))).await?;
        let tools_val = res.get("tools").cloned().unwrap_or_else(|| json!([]));
        let tools: Vec<McpToolDef> = serde_json::from_value(tools_val)?;
        Ok(tools)
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<McpCallToolResult> {
        let res = self
            .request(
                "tools/call",
                Some(json!({
                    "name": name,
                    "arguments": arguments
                })),
            )
            .await?;
        let parsed: McpCallToolResult = serde_json::from_value(res)?;
        Ok(parsed)
    }

    pub async fn is_alive(&self) -> bool {
        let mut child = self.child.lock().await;
        matches!(child.try_wait(), Ok(None))
    }

    pub async fn shutdown(&self) {
        let mut child = self.child.lock().await;
        let _ = child.kill().await;
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<()> {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: None,
            method: method.into(),
            params,
        };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: method.into(),
            params,
        };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');

        {
            let mut stdin = self.stdin.lock().await;
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await?;
        }

        let mut stdout = self.stdout.lock().await;
        let resp_fut = async {
            let mut buf = String::new();
            loop {
                buf.clear();
                let n = stdout.read_line(&mut buf).await?;
                if n == 0 {
                    let tail = self.stderr_tail.lock().await;
                    let err_ctx = tail.iter().cloned().collect::<Vec<_>>().join(" | ");
                    anyhow::bail!("MCP server closed stdout unexpectedly ({err_ctx})");
                }
                let trimmed = buf.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(resp) = serde_json::from_str::<JsonRpcResponse>(trimmed) {
                    if resp.id == Some(json!(id)) {
                        if let Some(err) = resp.error {
                            anyhow::bail!("MCP error {}: {}", err.code, err.message);
                        }
                        return Ok(resp.result.unwrap_or(Value::Null));
                    }
                }
            }
        };

        tokio::time::timeout(Duration::from_secs(45), resp_fut)
            .await
            .context("Timed out waiting for stdio MCP response")?
    }
}
