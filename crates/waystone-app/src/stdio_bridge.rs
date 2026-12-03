use anyhow::{Context, Result};
use std::io::{BufRead, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::time::Duration;
use waystone_core::AppConfig;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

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
            .timeout(Duration::from_secs(60))
            .build()?;

        ensure_daemon_running(&client, &base_url, port).await?;

        let stdin = std::io::stdin();
        let mut stdout = std::io::stdout();
        let mut line = String::new();
        let mut handle = stdin.lock();
        let mut session_id: Option<String> = None;

        loop {
            line.clear();
            let n = handle.read_line(&mut line)?;
            if n == 0 {
                break;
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
                    writeln!(stdout, "{err_json}")?;
                    stdout.flush()?;
                    continue;
                }
            };

            let mut req = client.post(&mcp_url).json(&val);
            if let Some(ref sid) = session_id {
                req = req.header("Mcp-Session-Id", sid.as_str());
            }

            match req.send().await {
                Ok(r) => {
                    if let Some(hdr) = r
                        .headers()
                        .get("mcp-session-id")
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        session_id = Some(hdr.to_string());
                    }
                    if r.status() == reqwest::StatusCode::ACCEPTED {
                        // Notification, no response expected on stdout
                        continue;
                    }
                    let text = r.text().await.unwrap_or_default();
                    let compact = text.trim();
                    if !compact.is_empty() {
                        writeln!(stdout, "{compact}")?;
                        stdout.flush()?;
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
                        writeln!(stdout, "{err_json}")?;
                        stdout.flush()?;
                    }
                }
            }
        }

        Ok::<(), anyhow::Error>(())
    })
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
