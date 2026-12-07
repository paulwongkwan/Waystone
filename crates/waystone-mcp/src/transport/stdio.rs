use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{Mutex, Notify};

use crate::job::{spawn_hidden_stdio, WindowsJobObject};
use crate::protocol::{JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef};

/// Async JSON-RPC 2.0 stdio transport for a single lazy-spawned MCP child process.
pub struct StdioClient {
    child: Mutex<Child>,
    rpc_lock: Mutex<()>,
    stdin: Mutex<ChildStdin>,
    stdout: Mutex<BufReader<ChildStdout>>,
    next_id: AtomicU64,
    broken: AtomicBool,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    stderr_done_flag: Arc<AtomicBool>,
    stderr_done: Arc<Notify>,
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

        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(200)));
        let stderr_done_flag = Arc::new(AtomicBool::new(stderr.is_none()));
        let stderr_done = Arc::new(Notify::new());
        if let Some(err_stream) = stderr {
            let buf = stderr_tail.clone();
            let done_flag = stderr_done_flag.clone();
            let done_notify = stderr_done.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_stream).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    let stamped = format!("[{}] {}", chrono::Local::now().format("%H:%M:%S"), line);
                    let mut guard = buf.lock().await;
                    if guard.len() >= 200 {
                        guard.pop_front();
                    }
                    guard.push_back(stamped);
                }
                done_flag.store(true, Ordering::Release);
                done_notify.notify_waiters();
            });
        }

        let client = Self {
            child: Mutex::new(child),
            rpc_lock: Mutex::new(()),
            stdin: Mutex::new(stdin),
            stdout: Mutex::new(BufReader::new(stdout)),
            next_id: AtomicU64::new(1),
            broken: AtomicBool::new(false),
            stderr_tail,
            stderr_done_flag,
            stderr_done,
        };

        let _ = client
            .request_with_timeout(
                "initialize",
                Some(json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "Waystone", "version": "0.1.0" }
                })),
                Duration::from_secs(120),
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

    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Acquire)
    }

    pub async fn is_alive(&self) -> bool {
        if self.broken.load(Ordering::Acquire) {
            return false;
        }
        let mut child = self.child.lock().await;
        matches!(child.try_wait(), Ok(None))
    }

    pub async fn shutdown(&self) {
        self.broken.store(true, Ordering::Release);
        let mut child = self.child.lock().await;
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }

    pub async fn stderr_lines(&self) -> Vec<String> {
        self.stderr_tail.lock().await.iter().cloned().collect()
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
        if let Err(err) = stdin.write_all(line.as_bytes()).await {
            self.broken.store(true, Ordering::Release);
            return Err(err.into());
        }
        if let Err(err) = stdin.flush().await {
            self.broken.store(true, Ordering::Release);
            return Err(err.into());
        }
        Ok(())
    }

    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value> {
        self.request_with_timeout(method, params, Duration::from_secs(45))
            .await
    }

    async fn request_with_timeout(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let _rpc_guard = self.rpc_lock.lock().await;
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
            if let Err(err) = stdin.write_all(line.as_bytes()).await {
                self.broken.store(true, Ordering::Release);
                return Err(err).context("stdio write failed (process closed)");
            }
            if let Err(err) = stdin.flush().await {
                self.broken.store(true, Ordering::Release);
                return Err(err).context("stdio write failed (process closed)");
            }
        }

        let mut stdout = self.stdout.lock().await;
        let resp_fut = async {
            let mut buf = String::new();
            let mut stdout_noise: VecDeque<String> = VecDeque::with_capacity(8);
            loop {
                buf.clear();
                let n = match stdout.read_line(&mut buf).await {
                    Ok(n) => n,
                    Err(err) => {
                        self.broken.store(true, Ordering::Release);
                        return Err(err.into());
                    }
                };
                if n == 0 {
                    self.broken.store(true, Ordering::Release);
                    if !self.stderr_done_flag.load(Ordering::Acquire) {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(300),
                            self.stderr_done.notified(),
                        )
                        .await;
                    }
                    let exit_note = {
                        let mut child = self.child.lock().await;
                        match child.try_wait() {
                            Ok(Some(status)) => format!("exit={status}"),
                            Ok(None) => match tokio::time::timeout(
                                Duration::from_millis(250),
                                child.wait(),
                            )
                            .await
                            {
                                Ok(Ok(status)) => format!("exit={status}"),
                                Ok(Err(_)) => "exit unknown".to_string(),
                                Err(_) => "still running".to_string(),
                            },
                            Err(_) => "exit unknown".to_string(),
                        }
                    };
                    let tail = self.stderr_tail.lock().await;
                    let err_ctx = tail.iter().cloned().collect::<Vec<_>>().join(" | ");
                    let out_ctx = stdout_noise.iter().cloned().collect::<Vec<_>>().join(" | ");
                    match (err_ctx.is_empty(), out_ctx.is_empty()) {
                        (true, true) => anyhow::bail!(
                            "MCP server closed stdout unexpectedly ({exit_note}; check Node.js/uvx installation or npm cache)"
                        ),
                        (false, true) => anyhow::bail!(
                            "MCP server closed stdout unexpectedly ({exit_note}; {err_ctx})"
                        ),
                        (true, false) => anyhow::bail!(
                            "MCP server closed stdout unexpectedly ({exit_note}; stdout: {out_ctx})"
                        ),
                        (false, false) => anyhow::bail!(
                            "MCP server closed stdout unexpectedly ({exit_note}; {err_ctx}; stdout: {out_ctx})"
                        ),
                    }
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
                } else {
                    if stdout_noise.len() >= 8 {
                        stdout_noise.pop_front();
                    }
                    stdout_noise.push_back(trimmed.to_string());
                }
            }
        };

        match tokio::time::timeout(timeout, resp_fut).await {
            Ok(res) => res,
            Err(_) => {
                self.broken.store(true, Ordering::Release);
                anyhow::bail!("Timed out waiting for stdio MCP response")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_stdio_requests_do_not_drop_responses() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("echo_stdio.py");
        std::fs::write(
            &script,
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
    elif m == "tools/call":
        arg = req["params"]["arguments"]["val"]
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"content": [{"type": "text", "text": f"echo:{arg}"}], "isError": False}}
    else:
        resp = {"jsonrpc": "2.0", "id": rid, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();

        let client = StdioClient::spawn_and_initialize(
            "python",
            &["-u".into(), script.to_string_lossy().into_owned()],
            &BTreeMap::new(),
            None,
        )
        .await
        .unwrap();

        let (r1, r2, r3, r4) = tokio::join!(
            client.call_tool("echo", json!({ "val": "one" })),
            client.call_tool("echo", json!({ "val": "two" })),
            client.call_tool("echo", json!({ "val": "three" })),
            client.call_tool("echo", json!({ "val": "four" })),
        );
        assert_eq!(r1.unwrap().content[0].text.as_deref(), Some("echo:one"));
        assert_eq!(r2.unwrap().content[0].text.as_deref(), Some("echo:two"));
        assert_eq!(r3.unwrap().content[0].text.as_deref(), Some("echo:three"));
        assert_eq!(r4.unwrap().content[0].text.as_deref(), Some("echo:four"));
        client.shutdown().await;
    }
}
