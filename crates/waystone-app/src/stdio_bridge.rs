use anyhow::{Context, Result};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, RwLock};
use waystone_core::AppConfig;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

const MAX_STDIO_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SSE_PENDING_BYTES: usize = 4 * 1024 * 1024;
const MAX_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SSE_DATA_LINES: usize = 4096;

/// Incremental SSE (`text/event-stream`) line/frame decoder safe across arbitrary chunk boundaries
/// with bounded memory for both incomplete lines and accumulated event data.
#[derive(Default)]
struct SseEventParser {
    pending: Vec<u8>,
    data_lines: Vec<String>,
    data_bytes: usize,
    discarding_line: bool,
    discarding_event: bool,
}

impl SseEventParser {
    fn push_bytes(&mut self, mut bytes: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        while !bytes.is_empty() {
            if self.discarding_line {
                if let Some(pos) = bytes.iter().position(|&b| b == b'\n') {
                    self.discarding_line = false;
                    bytes = &bytes[pos + 1..];
                    continue;
                } else {
                    // Still inside oversized line; discard entire chunk.
                    return events;
                }
            }

            if let Some(pos) = bytes.iter().position(|&b| b == b'\n') {
                let segment = &bytes[..pos];
                bytes = &bytes[pos + 1..];
                if self.pending.len().saturating_add(segment.len()) > MAX_SSE_PENDING_BYTES {
                    self.pending.clear();
                    self.data_lines.clear();
                    self.data_bytes = 0;
                    self.discarding_event = true;
                    continue;
                }
                self.pending.extend_from_slice(segment);
                let mut raw_line = std::mem::take(&mut self.pending);
                if raw_line.last() == Some(&b'\r') {
                    raw_line.pop();
                }
                let line = String::from_utf8_lossy(&raw_line);
                self.process_line(&line, &mut events);
            } else {
                if self.pending.len().saturating_add(bytes.len()) > MAX_SSE_PENDING_BYTES {
                    self.pending.clear();
                    self.data_lines.clear();
                    self.data_bytes = 0;
                    self.discarding_line = true;
                    self.discarding_event = true;
                    return events;
                }
                self.pending.extend_from_slice(bytes);
                break;
            }
        }
        events
    }

    fn process_line(&mut self, line: &str, events: &mut Vec<String>) {
        if line.is_empty() {
            if self.discarding_event {
                self.discarding_event = false;
                self.data_lines.clear();
                self.data_bytes = 0;
            } else if !self.data_lines.is_empty() {
                events.push(self.data_lines.join("\n"));
                self.data_lines.clear();
                self.data_bytes = 0;
            }
        } else if self.discarding_event || line.starts_with(':') {
            // Keepalive / SSE comment frame or discarding oversized event
        } else if let Some(rest) = line.strip_prefix("data:") {
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            let next_bytes = self.data_bytes.saturating_add(payload.len());
            if self.data_lines.len() >= MAX_SSE_DATA_LINES || next_bytes > MAX_SSE_EVENT_BYTES {
                self.discarding_event = true;
                self.data_lines.clear();
                self.data_bytes = 0;
            } else {
                self.data_bytes = next_bytes;
                self.data_lines.push(payload.to_string());
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum BoundedLine {
    Eof,
    Line(Vec<u8>),
    TooLong,
}

async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let mut overflowed = false;
    loop {
        let avail = reader.fill_buf().await?;
        if avail.is_empty() {
            if overflowed {
                return Ok(BoundedLine::TooLong);
            }
            if buf.is_empty() {
                return Ok(BoundedLine::Eof);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(BoundedLine::Line(buf));
        }

        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            if !overflowed {
                if buf.len().saturating_add(pos) > max_bytes {
                    overflowed = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&avail[..pos]);
                }
            }
            reader.consume(pos + 1);
            if overflowed {
                return Ok(BoundedLine::TooLong);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(BoundedLine::Line(buf));
        } else {
            let n = avail.len();
            if !overflowed {
                if buf.len().saturating_add(n) > max_bytes {
                    overflowed = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(avail);
                }
            }
            reader.consume(n);
        }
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

/// Compacts valid JSON into a single-line string (preventing embedded newlines from breaking
/// newline-delimited JSON-RPC framing). Returns `None` for empty or non-JSON text.
fn compact_json_line(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    serde_json::to_string(&parsed).ok()
}

/// Synthesizes a compact single-line JSON-RPC error response for either a single request object
/// or a JSON-RPC batch array. Notifications (missing or null `id`) are skipped.
fn synthesize_jsonrpc_error_for_payload(
    val: &serde_json::Value,
    code: i64,
    message: &str,
) -> Option<String> {
    crate::logging::append_error_log("stdio_bridge", &format!("JSON-RPC {code}: {message}"));
    if let Some(items) = val.as_array() {
        let mut errs = Vec::new();
        for item in items {
            if let Some(id) = item.get("id").filter(|v| !v.is_null()) {
                errs.push(serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": code, "message": message }
                }));
            }
        }
        if errs.is_empty() {
            None
        } else {
            serde_json::to_string(&errs).ok()
        }
    } else {
        let req_id = val.get("id").filter(|v| !v.is_null())?;
        let err_json = serde_json::json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": { "code": code, "message": message }
        });
        serde_json::to_string(&err_json).ok()
    }
}

fn load_local_auth_token() -> Option<String> {
    std::env::var("WAYSTONE_LOCAL_AUTH_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn is_retryable_transport_error(err: &reqwest::Error) -> bool {
    if err.is_connect() {
        return true;
    }
    let mut source = std::error::Error::source(err);
    while let Some(cur) = source {
        if let Some(io_err) = cur.downcast_ref::<std::io::Error>() {
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionRefused
            ) {
                return true;
            }
        }
        source = cur.source();
    }
    let lower = err.to_string().to_ascii_lowercase();
    lower.contains("connection reset")
        || lower.contains("broken pipe")
        || lower.contains("unexpected eof")
        || lower.contains("connection closed")
        || lower.contains("incomplete message")
}

async fn is_waystone_healthy(client: &reqwest::Client, health_url: &str) -> bool {
    let Ok(resp) = client.get(health_url).send().await else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(val) = resp.json::<serde_json::Value>().await else {
        return false;
    };
    val.get("name").and_then(|v| v.as_str()) == Some("Waystone")
}

/// Ultra-slim (<3 MB RAM) stdin/stdout JSON-RPC bridge to Waystone's local Streamable HTTP `/mcp` server.
/// Does NOT initialize Slint, SQLite, or any plugin runtime.
pub fn run_stdio_bridge(port_override: Option<u16>) -> Result<()> {
    let port = port_override.unwrap_or_else(load_port_fast);
    let base_url = format!("http://127.0.0.1:{port}");
    let mcp_url = format!("{base_url}/mcp");
    let auth_token = Arc::new(load_local_auth_token());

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
            let mut stdout = tokio::io::stdout();
            while let Some(mut line) = stdout_rx.recv().await {
                line.push('\n');
                if stdout.write_all(line.as_bytes()).await.is_err()
                    || stdout.flush().await.is_err()
                {
                    break;
                }
            }
        });

        let session_id: Arc<RwLock<Option<String>>> = Arc::new(RwLock::new(None));
        let sse_url = mcp_url.clone();
        let sse_session = Arc::clone(&session_id);
        let sse_auth = Arc::clone(&auth_token);
        let sse_stdout_tx = stdout_tx.clone();
        let sse_task = tokio::spawn(async move {
            run_sse_forwarder(sse_client, sse_url, sse_session, sse_auth, sse_stdout_tx).await;
        });

        let mut reader = BufReader::new(tokio::io::stdin());
        loop {
            let raw_bytes = match read_bounded_line(&mut reader, MAX_STDIO_LINE_BYTES).await {
                Ok(BoundedLine::Eof) => break,
                Ok(BoundedLine::TooLong) => {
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
                Ok(BoundedLine::Line(bytes)) => bytes,
                Err(_) => break,
            };

            let line = match std::str::from_utf8(&raw_bytes) {
                Ok(s) => s,
                Err(e) => {
                    let err_json = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32700, "message": format!("Invalid UTF-8: {e}") }
                    });
                    if stdout_tx.send(err_json.to_string()).is_err() {
                        break;
                    }
                    continue;
                }
            };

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

            let mut resp = send_mcp_post(&client, &mcp_url, &session_id, auth_token.as_deref(), &val).await;
            if let Err(ref err) = resp {
                if is_retryable_transport_error(err)
                    && ensure_daemon_running(&client, &base_url, port).await.is_ok()
                {
                    *session_id.write().await = None;
                    resp = send_mcp_post(&client, &mcp_url, &session_id, auth_token.as_deref(), &val).await;
                }
            }
            if let Ok(ref r) = resp {
                if r.status() == reqwest::StatusCode::NOT_FOUND
                    && session_id.read().await.is_some()
                {
                    *session_id.write().await = None;
                    resp = send_mcp_post(&client, &mcp_url, &session_id, auth_token.as_deref(), &val).await;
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
                    let status = r.status();
                    if status == reqwest::StatusCode::ACCEPTED
                        || status == reqwest::StatusCode::NO_CONTENT
                    {
                        // Notification, no response expected on stdout
                        continue;
                    }
                    let text = r.text().await.unwrap_or_default();
                    if !status.is_success() {
                        let out_line = compact_json_line(&text)
                            .filter(|s| {
                                serde_json::from_str::<serde_json::Value>(s)
                                    .ok()
                                    .is_some_and(|v| {
                                        v.is_array() || v.get("jsonrpc").is_some()
                                    })
                            })
                            .or_else(|| {
                                let detail = text.trim();
                                let msg = if detail.is_empty() {
                                    format!("Waystone gateway HTTP {status}")
                                } else {
                                    format!("Waystone gateway HTTP {status}: {detail}")
                                };
                                synthesize_jsonrpc_error_for_payload(&val, -32000, &msg)
                            });
                        if let Some(line) = out_line {
                            if stdout_tx.send(line).is_err() {
                                break;
                            }
                        }
                        continue;
                    }
                    if let Some(compact) = compact_json_line(&text) {
                        if stdout_tx.send(compact).is_err() {
                            break;
                        }
                    } else if !text.trim().is_empty() {
                        if let Some(err_line) = synthesize_jsonrpc_error_for_payload(
                            &val,
                            -32000,
                            "Waystone gateway returned non-JSON response",
                        ) {
                            if stdout_tx.send(err_line).is_err() {
                                break;
                            }
                        }
                    }
                }
                Err(err) => {
                    if let Some(err_line) = synthesize_jsonrpc_error_for_payload(
                        &val,
                        -32000,
                        &format!("Waystone gateway unreachable: {err}"),
                    ) {
                        if stdout_tx.send(err_line).is_err() {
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
    auth_token: Option<&str>,
    val: &serde_json::Value,
) -> std::result::Result<reqwest::Response, reqwest::Error> {
    let mut req = client.post(mcp_url).json(val);
    if let Some(sid) = session_id.read().await.as_deref() {
        req = req.header("Mcp-Session-Id", sid);
    }
    if let Some(tok) = auth_token {
        req = req.header("Authorization", format!("Bearer {tok}"));
    }
    req.send().await
}

async fn run_sse_forwarder(
    client: reqwest::Client,
    mcp_url: String,
    session_id: Arc<RwLock<Option<String>>>,
    auth_token: Arc<Option<String>>,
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
        if let Some(tok) = auth_token.as_deref() {
            req = req.header("Authorization", format!("Bearer {tok}"));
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
    if is_waystone_healthy(client, &health_url).await {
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
        if is_waystone_healthy(client, &health_url).await {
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
    fn sse_parser_bounds_pending_and_recovers_after_oversized_event() {
        let mut parser = SseEventParser::default();
        let huge = vec![b'x'; MAX_SSE_PENDING_BYTES + 64];
        assert!(parser.push_bytes(&huge).is_empty());
        assert!(parser.pending.is_empty());
        // End oversized line and oversized event, then deliver a valid event
        let events = parser.push_bytes(
            b"\n\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n",
        );
        assert_eq!(events.len(), 1);
        assert!(extract_notification_json(&events[0]).is_some());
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

    #[test]
    fn compact_json_line_strips_newlines_and_rejects_plain_text() {
        let pretty = "{\n  \"jsonrpc\": \"2.0\",\n  \"id\": 1,\n  \"result\": {}\n}\n";
        let compact = compact_json_line(pretty).unwrap();
        assert!(!compact.contains('\n'));
        assert_eq!(compact, r#"{"id":1,"jsonrpc":"2.0","result":{}}"#);
        assert!(compact_json_line("Unauthorized").is_none());
        assert!(compact_json_line("Forbidden Host").is_none());
    }

    #[test]
    fn synthesize_jsonrpc_error_handles_single_and_batch_payloads() {
        let single = serde_json::json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list"});
        let err_single = synthesize_jsonrpc_error_for_payload(&single, -32000, "Unauthorized").unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&err_single).unwrap();
        assert_eq!(parsed["id"], 7);
        assert_eq!(parsed["error"]["code"], -32000);

        // Notification produces no error
        let notif = serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert!(synthesize_jsonrpc_error_for_payload(&notif, -32000, "err").is_none());

        // Batch emits errors only for items with id
        let batch = serde_json::json!([
            {"jsonrpc": "2.0", "id": 1, "method": "ping"},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": "two", "method": "tools/list"}
        ]);
        let err_batch = synthesize_jsonrpc_error_for_payload(&batch, -32000, "HTTP 401").unwrap();
        let arr: serde_json::Value = serde_json::from_str(&err_batch).unwrap();
        assert_eq!(arr.as_array().unwrap().len(), 2);
        assert_eq!(arr[0]["id"], 1);
        assert_eq!(arr[1]["id"], "two");
    }

    #[tokio::test]
    async fn read_bounded_line_drains_oversized_and_preserves_subsequent_lines() {
        let input = b"{\"ok\":1}\r\n0123456789abcdef\n\xff\xfe\n{\"ok\":2}\n";
        let mut reader = BufReader::new(&input[..]);
        assert_eq!(
            read_bounded_line(&mut reader, 10).await.unwrap(),
            BoundedLine::Line(b"{\"ok\":1}".to_vec())
        );
        assert_eq!(
            read_bounded_line(&mut reader, 10).await.unwrap(),
            BoundedLine::TooLong
        );
        // Invalid UTF-8 bytes are returned intact so caller can emit -32700 without exiting
        assert_eq!(
            read_bounded_line(&mut reader, 10).await.unwrap(),
            BoundedLine::Line(vec![0xff, 0xfe])
        );
        assert_eq!(
            read_bounded_line(&mut reader, 10).await.unwrap(),
            BoundedLine::Line(b"{\"ok\":2}".to_vec())
        );
        assert_eq!(
            read_bounded_line(&mut reader, 10).await.unwrap(),
            BoundedLine::Eof
        );
    }

    #[tokio::test]
    async fn is_waystone_healthy_checks_waystone_name_in_json() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            for body in [
                r#"{"status":"ok","name":"Waystone"}"#,
                r#"{"status":"ok","name":"NotWaystone"}"#,
            ] {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut buf = [0u8; 512];
                    let _ = sock.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let url = format!("http://127.0.0.1:{port}/health");
        assert!(is_waystone_healthy(&client, &url).await);
        assert!(!is_waystone_healthy(&client, &url).await);
        srv.await.unwrap();
    }
}
