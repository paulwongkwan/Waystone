use anyhow::{Context, Result};
use std::io::Write;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, RwLock};
use waystone_core::AppConfig;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

/// Incremental SSE (`text/event-stream`) line/frame decoder safe across arbitrary chunk boundaries.
#[derive(Default)]
struct SseEventParser {
    pending: Vec<u8>,
    data_lines: Vec<String>,
}

impl SseEventParser {
    fn push_bytes(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let mut raw_line: Vec<u8> = self.pending.drain(..=pos).collect();
            // Remove trailing '\n' and optional '\r'.
            raw_line.pop();
            if raw_line.last() == Some(&b'\r') {
                raw_line.pop();
            }
            let line = String::from_utf8_lossy(&raw_line);
            if line.is_empty() {
                if !self.data_lines.is_empty() {
                    events.push(self.data_lines.join("\n"));
                    self.data_lines.clear();
                }
            } else if line.starts_with(':') {
                // Keepalive / SSE comment frame
            } else if let Some(rest) = line.strip_prefix("data:") {
                let payload = rest.strip_prefix(' ').unwrap_or(rest);
                self.data_lines.push(payload.to_string());
            }
        }
        events
    }
}

/// Validates that an SSE data frame is a compact JSON-RPC 2.0 `notifications/*` message.
fn extract_notification_json(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let is_jsonrpc2 = val.get("jsonrpc").and_then(|v| v.as_str()) == Some("2.0");
    let is_notification = val
        .get("method")
        .and_then(|v| v.as_str())
        .is_some_and(|m| m.starts_with("notifications/"));
    if is_jsonrpc2 && is_notification {
        serde_json::to_string(&val).ok()
    } else {
        None
    }
}

/// Ultra-slim (<3 MB RAM) stdin/stdout JSON-RPC bridge to Waystone's local Streamable HTTP `/mcp` server.
/// Does NOT initialize Slint, SQLite, or any plugin runtime.
pub fn run_stdio_bridge(port_override: Option<u16>) -> Result<()> {
    let port = port_override.unwrap_or_else(load_port_fast);
    let base_url = format!("http://127.0.0.1:{port}");
    let mcp_url = format!("{base_url}/mcp");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    rt.block_on(async move {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(180))
            .build()?;
        let sse_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()?;

        ensure_daemon_running(&client, &base_url, port).await?;

        let (stdout_tx, mut stdout_rx) = mpsc::unbounded_channel::<String>();
        let writer_task = tokio::spawn(async move {
            let mut stdout = std::io::stdout();
            while let Some(line) = stdout_rx.recv().await {
                if writeln!(stdout, "{line}").is_err() || stdout.flush().is_err() {
                    break;
                }
            }
        });

        let session_id: Arc<RwLock<Option<String>>> = Arc::new(RwLock::new(None));
        let sse_url = mcp_url.clone();
        let sse_session = Arc::clone(&session_id);
        let sse_stdout_tx = stdout_tx.clone();
        let sse_task = tokio::spawn(async move {
            run_sse_forwarder(sse_client, sse_url, sse_session, sse_stdout_tx).await;
        });

        const MAX_STDIO_LINE_BYTES: usize = 16 * 1024 * 1024;
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.len() > MAX_STDIO_LINE_BYTES {
                let err_json = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32600, "message": "JSON-RPC message exceeds 16 MiB limit" }
                });
                if stdout_tx.send(err_json.to_string()).is_err() {
                    break;
                }
                continue;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let val: serde_json::Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    let err_json = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32700, "message": format!("Invalid JSON: {e}") }
                    });
                    if stdout_tx.send(err_json.to_string()).is_err() {
                        break;
                    }
                    continue;
                }
            };

            let mut resp = send_mcp_post(&client, &mcp_url, &session_id, &val).await;
            if let Err(ref err) = resp {
                if err.is_connect() && ensure_daemon_running(&client, &base_url, port).await.is_ok() {
                    *session_id.write().await = None;
                    resp = send_mcp_post(&client, &mcp_url, &session_id, &val).await;
                }
            }

            match resp {
                Ok(r) => {
                    if let Some(hdr) = r
                        .headers()
                        .get("mcp-session-id")
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                    {
                        *session_id.write().await = Some(hdr);
                    }
                    if r.status() == reqwest::StatusCode::ACCEPTED {
                        // Notification, no response expected on stdout
                        continue;
                    }
                    let text = r.text().await.unwrap_or_default();
                    let compact = text.trim();
                    if !compact.is_empty() && stdout_tx.send(compact.to_string()).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let req_id = val.get("id").cloned().unwrap_or(serde_json::Value::Null);
                    if !req_id.is_null() {
                        let err_json = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": { "code": -32000, "message": format!("Waystone gateway unreachable: {err}") }
                        });
                        if stdout_tx.send(err_json.to_string()).is_err() {
                            break;
                        }
                    }
                }
            }
        }

        sse_task.abort();
        drop(stdout_tx);
        let _ = writer_task.await;

        Ok::<(), anyhow::Error>(())
    })
}

async fn send_mcp_post(
    client: &reqwest::Client,
    mcp_url: &str,
    session_id: &Arc<RwLock<Option<String>>>,
    val: &serde_json::Value,
) -> std::result::Result<reqwest::Response, reqwest::Error> {
    let mut req = client.post(mcp_url).json(val);
    if let Some(sid) = session_id.read().await.as_deref() {
        req = req.header("Mcp-Session-Id", sid);
    }
    req.send().await
}

async fn run_sse_forwarder(
    client: reqwest::Client,
    mcp_url: String,
    session_id: Arc<RwLock<Option<String>>>,
    stdout_tx: mpsc::UnboundedSender<String>,
) {
    let mut backoff_secs = 1u64;
    loop {
        let mut req = client
            .get(&mcp_url)
            .header("Accept", "text/event-stream");
        if let Some(sid) = session_id.read().await.as_deref() {
            req = req.header("Mcp-Session-Id", sid);
        }

        if let Ok(mut resp) = req.send().await {
            if resp.status().is_success() {
                backoff_secs = 1;
                let mut parser = SseEventParser::default();
                while let Ok(Some(chunk)) = resp.chunk().await {
                    for raw_data in parser.push_bytes(&chunk) {
                        if let Some(compact) = extract_notification_json(&raw_data) {
                            if stdout_tx.send(compact).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }

        if stdout_tx.is_closed() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(10);
    }
}

fn load_port_fast() -> u16 {
    let path = AppConfig::config_path();
    AppConfig::load_from_path(&path)
        .map(|c| c.port)
        .unwrap_or(waystone_core::config::DEFAULT_PORT)
}

async fn ensure_daemon_running(
    client: &reqwest::Client,
    base_url: &str,
    port: u16,
) -> Result<()> {
    let health_url = format!("{base_url}/health");
    if client.get(&health_url).send().await.is_ok() {
        return Ok(());
    }

    let exe = std::env::current_exe().context("Cannot resolve current waystone binary path")?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["daemon", "--port", &port.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    cmd.spawn().context("Failed to auto-start Waystone daemon")?;

    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(125)).await;
        if client.get(&health_url).send().await.is_ok() {
            return Ok(());
        }
    }

    anyhow::bail!("Timed out waiting for Waystone daemon at {health_url}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_parser_handles_chunk_splits_crlf_and_keepalives() {
        let mut parser = SseEventParser::default();

        // Keepalive comment + partial data split across chunks + CRLF line endings
        assert!(parser
            .push_bytes(b": keepalive\r\nevent: message\r\ndata: {\"jsonrpc\":\"2.0\",")
            .is_empty());
        assert!(parser
            .push_bytes(b"\"method\":\"notifications/tools/list_changed\"}\r\n")
            .is_empty());

        let events = parser.push_bytes(
            b"\r\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/prompts/list_changed\"}\n\n",
        );
        assert_eq!(events.len(), 2);
        assert_eq!(
            extract_notification_json(&events[0]).as_deref(),
            Some(r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#)
        );
        assert_eq!(
            extract_notification_json(&events[1]).as_deref(),
            Some(r#"{"jsonrpc":"2.0","method":"notifications/prompts/list_changed"}"#)
        );
    }

    #[test]
    fn extract_notification_json_filters_non_notification_frames() {
        assert!(extract_notification_json("").is_none());
        assert!(extract_notification_json("not json").is_none());
        assert!(extract_notification_json(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).is_none());
        assert!(
            extract_notification_json(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).is_none()
        );
        assert!(extract_notification_json(
            r#"{"jsonrpc": "2.0", "method": "notifications/resources/list_changed"}"#
        )
        .is_some());
    }
}
