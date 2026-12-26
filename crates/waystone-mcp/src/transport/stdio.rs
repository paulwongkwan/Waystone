use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{broadcast, oneshot, Mutex, Notify};
use waystone_core::WAYSTONE_RELEASE_VERSION;

use crate::job::{spawn_hidden_stdio, WindowsJobObject};
use crate::protocol::{
    JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef, TransportError,
};

const MAX_STDOUT_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_STDERR_LINE_BYTES: usize = 16 * 1024;
const MAX_LIST_TOOLS_PAGES: usize = 20;

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let avail = reader.fill_buf().await?;
        if avail.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() + take > max_bytes {
                reader.consume(take);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("Line exceeds {max_bytes} byte limit"),
                ));
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        let len = avail.len();
        if buf.len() + len > max_bytes {
            reader.consume(len);
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("Line exceeds {max_bytes} byte limit"),
            ));
        }
        buf.extend_from_slice(avail);
        reader.consume(len);
    }
}

async fn read_truncated_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let mut truncated = false;
    loop {
        let avail = reader.fill_buf().await?;
        if avail.is_empty() {
            if buf.is_empty() && !truncated {
                return Ok(None);
            }
            let mut s = String::from_utf8_lossy(&buf).into_owned();
            if truncated {
                s.push_str("...[truncated]");
            }
            return Ok(Some(s));
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if !truncated {
                let remaining = max_bytes.saturating_sub(buf.len());
                if pos > remaining {
                    buf.extend_from_slice(&avail[..remaining]);
                    truncated = true;
                } else {
                    buf.extend_from_slice(&avail[..take]);
                }
            }
            reader.consume(take);
            let mut s = String::from_utf8_lossy(&buf).into_owned();
            if truncated {
                s.push_str("...[truncated]");
            }
            return Ok(Some(s));
        }
        let len = avail.len();
        if !truncated {
            let remaining = max_bytes.saturating_sub(buf.len());
            if len > remaining {
                buf.extend_from_slice(&avail[..remaining]);
                truncated = true;
            } else {
                buf.extend_from_slice(avail);
            }
        }
        reader.consume(len);
    }
}

type PendingRpcMap =
    Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, TransportError>>>>>;

/// Full-duplex async JSON-RPC 2.0 stdio transport for a single lazy-spawned MCP child process.
pub struct StdioClient {
    child: Arc<Mutex<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    pending: PendingRpcMap,
    notifications: broadcast::Sender<Value>,
    next_id: AtomicU64,
    broken: Arc<AtomicBool>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    #[allow(dead_code)]
    stderr_done_flag: Arc<AtomicBool>,
    #[allow(dead_code)]
    stderr_done: Arc<Notify>,
    job: Option<Arc<WindowsJobObject>>,
}

impl StdioClient {
    pub async fn spawn_and_initialize(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        job: Option<&WindowsJobObject>,
    ) -> Result<Self> {
        Self::spawn_and_initialize_with_job(command, args, env, job, None).await
    }

    pub async fn spawn_and_initialize_with_job(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        job: Option<&WindowsJobObject>,
        owned_job: Option<Arc<WindowsJobObject>>,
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
                let mut reader = BufReader::new(err_stream);
                while let Ok(Some(line)) =
                    read_truncated_line(&mut reader, MAX_STDERR_LINE_BYTES).await
                {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    let stamped =
                        format!("[{}] {}", chrono::Local::now().format("%H:%M:%S"), trimmed);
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

        let child_arc = Arc::new(Mutex::new(child));
        let pending: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
        let (notif_tx, _) = broadcast::channel(32);

        let broken_flag = Arc::new(AtomicBool::new(false));
        let pending_reader = Arc::clone(&pending);
        let notif_reader = notif_tx.clone();
        let stderr_tail_reader = Arc::clone(&stderr_tail);
        let stderr_done_flag_reader = Arc::clone(&stderr_done_flag);
        let stderr_done_reader = Arc::clone(&stderr_done);
        let child_reader = Arc::clone(&child_arc);
        let broken_reader = Arc::clone(&broken_flag);

        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut stdout_noise: VecDeque<String> = VecDeque::with_capacity(8);
            let fail_reason = loop {
                match read_bounded_line(&mut reader, MAX_STDOUT_LINE_BYTES).await {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(resp) = serde_json::from_str::<JsonRpcResponse>(trimmed) {
                            if let Some(id_val) = resp.id.as_ref().and_then(|v| v.as_u64()) {
                                let tx = { pending_reader.lock().await.remove(&id_val) };
                                if let Some(tx) = tx {
                                    if let Some(err) = resp.error {
                                        let _ = tx.send(Err(TransportError::RpcError {
                                            code: err.code,
                                            message: err.message,
                                        }));
                                    } else {
                                        let _ = tx.send(Ok(resp.result.unwrap_or(Value::Null)));
                                    }
                                }
                                continue;
                            }
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                            if val.get("method").and_then(|m| m.as_str()).is_some() {
                                let _ = notif_reader.send(val);
                                continue;
                            }
                        }
                        if stdout_noise.len() >= 8 {
                            stdout_noise.pop_front();
                        }
                        stdout_noise.push_back(trimmed.chars().take(240).collect());
                    }
                    Ok(None) => {
                        if !stderr_done_flag_reader.load(Ordering::Acquire) {
                            let _ = tokio::time::timeout(
                                Duration::from_millis(300),
                                stderr_done_reader.notified(),
                            )
                            .await;
                        }
                        let exit_note = {
                            let mut c = child_reader.lock().await;
                            match c.try_wait() {
                                Ok(Some(status)) => format!("exit={status}"),
                                Ok(None) => match tokio::time::timeout(
                                    Duration::from_millis(250),
                                    c.wait(),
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
                        let tail = stderr_tail_reader.lock().await;
                        let err_ctx = tail.iter().cloned().collect::<Vec<_>>().join(" | ");
                        let out_ctx = stdout_noise.iter().cloned().collect::<Vec<_>>().join(" | ");
                        let msg = match (err_ctx.is_empty(), out_ctx.is_empty()) {
                            (true, true) => format!(
                                "MCP server closed stdout unexpectedly ({exit_note}; check Node.js/uvx installation or npm cache)"
                            ),
                            (false, true) => format!(
                                "MCP server closed stdout unexpectedly ({exit_note}; {err_ctx})"
                            ),
                            (true, false) => format!(
                                "MCP server closed stdout unexpectedly ({exit_note}; stdout: {out_ctx})"
                            ),
                            (false, false) => format!(
                                "MCP server closed stdout unexpectedly ({exit_note}; {err_ctx}; stdout: {out_ctx})"
                            ),
                        };
                        break msg;
                    }
                    Err(err) => {
                        break format!("stdio read error: {err}");
                    }
                }
            };

            broken_reader.store(true, Ordering::Release);
            let mut map = pending_reader.lock().await;
            for (_, tx) in map.drain() {
                let _ = tx.send(Err(TransportError::BrokenPipe(fail_reason.clone())));
            }
        });

        let client = Self {
            child: child_arc,
            stdin: Mutex::new(Some(stdin)),
            pending,
            notifications: notif_tx,
            next_id: AtomicU64::new(1),
            broken: broken_flag,
            stderr_tail,
            stderr_done_flag,
            stderr_done,
            job: owned_job,
        };

        if let Err(err) = client
            .request_with_timeout(
                "initialize",
                Some(json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "Waystone", "version": WAYSTONE_RELEASE_VERSION }
                })),
                Duration::from_secs(120),
            )
            .await
        {
            client.shutdown().await;
            return Err(err);
        }

        if let Err(err) = client
            .notify("notifications/initialized", Some(json!({})))
            .await
        {
            client.shutdown().await;
            return Err(err);
        }

        Ok(client)
    }

    pub fn subscribe_notifications(&self) -> broadcast::Receiver<Value> {
        self.notifications.subscribe()
    }

    pub async fn list_tools(&self) -> Result<Vec<McpToolDef>> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_LIST_TOOLS_PAGES {
            let params = match cursor {
                Some(ref c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = self.request("tools/list", Some(params)).await?;
            let tools_val = res.get("tools").cloned().unwrap_or_else(|| json!([]));
            let page: Vec<McpToolDef> = serde_json::from_value(tools_val)?;
            all.extend(page);
            cursor = res
                .get("nextCursor")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(all)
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
        // Close stdin first to give the child a chance to exit gracefully
        {
            let mut stdin_guard = self.stdin.lock().await;
            stdin_guard.take();
        }
        let mut child = self.child.lock().await;
        let pid = child.id();
        if tokio::time::timeout(Duration::from_millis(400), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        }
        #[cfg(unix)]
        if let (Some(pid), Some(ref job)) = (pid, &self.job) {
            job.unregister(pid);
        }
        #[cfg(not(unix))]
        let _ = (pid, &self.job);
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
        let mut stdin_guard = self.stdin.lock().await;
        let Some(stdin) = stdin_guard.as_mut() else {
            self.broken.store(true, Ordering::Release);
            return Err(anyhow::Error::new(TransportError::BrokenPipe(
                "stdio stdin closed".into(),
            )));
        };
        if let Err(err) = stdin.write_all(line.as_bytes()).await {
            self.broken.store(true, Ordering::Release);
            return Err(anyhow::Error::new(TransportError::BrokenPipe(format!(
                "stdio write failed: {err}"
            ))));
        }
        if let Err(err) = stdin.flush().await {
            self.broken.store(true, Ordering::Release);
            return Err(anyhow::Error::new(TransportError::BrokenPipe(format!(
                "stdio flush failed: {err}"
            ))));
        }
        Ok(())
    }

    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let secs = std::env::var("WAYSTONE_STDIO_CALL_TIMEOUT_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|n| n.clamp(5, 120))
            .unwrap_or(20);
        self.request_with_timeout(method, params, Duration::from_secs(secs))
            .await
    }

    async fn request_with_timeout(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        if self.broken.load(Ordering::Acquire) {
            return Err(anyhow::Error::new(TransportError::BrokenPipe(
                "stdio client is closed".into(),
            )));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: method.into(),
            params,
        };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');

        let (tx, rx) = oneshot::channel();
        {
            self.pending.lock().await.insert(id, tx);
        }

        {
            let mut stdin_guard = self.stdin.lock().await;
            let write_res = match stdin_guard.as_mut() {
                Some(stdin) => match stdin.write_all(line.as_bytes()).await {
                    Ok(()) => stdin.flush().await,
                    Err(e) => Err(e),
                },
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "stdin closed",
                )),
            };
            if let Err(err) = write_res {
                self.pending.lock().await.remove(&id);
                self.broken.store(true, Ordering::Release);
                return Err(anyhow::Error::new(TransportError::BrokenPipe(format!(
                    "stdio write failed (process closed): {err}"
                ))));
            }
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(terr))) => {
                if matches!(terr, TransportError::BrokenPipe(_)) {
                    self.broken.store(true, Ordering::Release);
                }
                Err(anyhow::Error::new(terr))
            }
            Ok(Err(_)) => {
                self.broken.store(true, Ordering::Release);
                Err(anyhow::Error::new(TransportError::BrokenPipe(
                    "stdio reader task terminated".into(),
                )))
            }
            Err(_) => {
                self.pending.lock().await.remove(&id);
                self.broken.store(true, Ordering::Release);
                Err(anyhow::Error::new(TransportError::Timeout(
                    "Timed out waiting for stdio MCP response".into(),
                )))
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

        let python = if cfg!(windows) { "python" } else { "python3" };
        let client = StdioClient::spawn_and_initialize(
            python,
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

    #[tokio::test]
    async fn read_truncated_line_drains_oversized_stderr_and_continues() {
        let mut payload = "A".repeat(MAX_STDERR_LINE_BYTES + 2048);
        payload.push_str("\nsecond line\n");
        let mut reader = BufReader::new(payload.as_bytes());

        let first = read_truncated_line(&mut reader, MAX_STDERR_LINE_BYTES)
            .await
            .unwrap()
            .unwrap();
        assert!(first.ends_with("...[truncated]"));
        assert!(first.len() <= MAX_STDERR_LINE_BYTES + 32);

        let second = read_truncated_line(&mut reader, MAX_STDERR_LINE_BYTES)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second, "second line\n");
        assert!(read_truncated_line(&mut reader, MAX_STDERR_LINE_BYTES)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn broken_flag_reflects_stdout_reader_eof() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("exit_after_init.py");
        std::fs::write(
            &script,
            r#"import sys, json
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    m = req.get("method")
    rid = req.get("id")
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}}}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif m == "notifications/initialized":
        sys.stdout.close()
        break
"#,
        )
        .unwrap();

        let python = if cfg!(windows) { "python" } else { "python3" };
        let client = StdioClient::spawn_and_initialize(
            python,
            &["-u".into(), script.to_string_lossy().into_owned()],
            &BTreeMap::new(),
            None,
        )
        .await
        .unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            while !client.is_broken() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("StdioClient.is_broken() must flip true when stdout reader hits EOF");
        assert!(!client.is_alive().await);
        client.shutdown().await;
    }
}
