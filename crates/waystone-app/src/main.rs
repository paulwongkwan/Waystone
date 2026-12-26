#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod gui;
mod logging;
mod platform;
mod stdio_bridge;
mod tray;
mod updater;

pub const CURRENT_RELEASE_VERSION: &str = waystone_core::WAYSTONE_RELEASE_VERSION;

use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;
use waystone_core::{AppConfig, Database, SecretVault};
use waystone_mcp::McpGateway;
use waystone_skills::{
    start_skill_watcher_with_callback, sync_skill_directories, update_all_linked_skills_with_token,
};

fn main() -> Result<()> {
    install_panic_hook();
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|m| {
        matches!(
            m.as_str(),
            "--help"
                | "-h"
                | "help"
                | "--version"
                | "-V"
                | "version"
                | "status"
                | "doctor"
                | "export-diagnostics"
                | "sync-routers"
        )
    }) {
        attach_parent_console();
    }

    let cli = parse_cli_args(&args)?;
    let mode = cli.mode.as_str();
    let port_override = cli.port_override;

    if matches!(mode, "--help" | "-h" | "help") {
        print_cli_help();
        return Ok(());
    }
    if matches!(mode, "--version" | "-V" | "version") {
        println!("waystone {}", CURRENT_RELEASE_VERSION);
        return Ok(());
    }
    if mode == "status" {
        return run_cli_status(port_override);
    }
    if mode == "doctor" {
        return gui::doctor::run_cli_doctor(port_override);
    }
    if mode == "export-diagnostics" {
        return gui::doctor::run_cli_export_diagnostics(cli.export_out, port_override);
    }

    if mode == "stdio" {
        let cfg = AppConfig::load_or_default();
        logging::set_error_log_enabled(cfg.error_log_enabled);
        return stdio_bridge::run_stdio_bridge(port_override);
    }

    if mode == "sync-routers" {
        let config = AppConfig::load_or_default();
        let mut manifests = waystone_mcp::default_plugins();
        manifests.extend(config.custom_plugins.clone());
        let enabled: Vec<_> = manifests
            .into_iter()
            .filter(|m| config.is_plugin_enabled(&m.id, m.default_enabled))
            .collect();
        let count = waystone_agents::sync_connected_agent_routers(&config, &enabled)?;
        println!("Synced Waystone router skills/rules for {count} connected agent(s)");
        return Ok(());
    }

    let mut config = AppConfig::load_or_default();
    if let Some(p) = port_override {
        config.runtime_port_override = Some(p);
    }
    // Pin the port actually bound for this run; Settings edits only change the saved port.
    config.runtime_port_override = Some(config.effective_port());
    let port = config.effective_port();

    // Single-instance check for GUI mode: if Waystone is already running on this port,
    // ask it to restore & focus its window in the Taskbar and exit cleanly.
    if mode != "daemon" && try_activate_existing_instance(port) {
        return Ok(());
    }

    // Inno Setup 6.4+ enables RedirectionGuard (ProcessRedirectionTrustPolicy) on setup.exe,
    // which Windows inherits onto post-install child processes and breaks NTFS junctions used by
    // uv/uvx/pnpm/nvm (os error 448: ERROR_UNTRUSTED_MOUNT_POINT). Relaunch once via explorer.exe
    // so Waystone and all spawned stdio MCP servers run without inherited RedirectionGuard.
    #[cfg(windows)]
    if mode == "gui"
        && args.len() == 1
        && std::env::var_os("WAYSTONE_DATA_DIR").is_none()
        && relaunch_without_redirection_guard()
    {
        return Ok(());
    }

    logging::set_error_log_enabled(config.error_log_enabled);
    let daily_logger = logging::init_logging(logging::logs_dir());
    if let Some(ref logger) = daily_logger {
        tracing::info!(
            "Waystone v{} starting (mode={}, port={}, log={})",
            CURRENT_RELEASE_VERSION,
            mode,
            port,
            logger.current_log_path().display()
        );
    }

    let db = Database::open_default()?;
    let vault = SecretVault::open_default()?;
    let _ = sync_skill_directories(&db, &config.watched_skill_dirs);
    let startup_links = config.linked_skill_urls.clone();

    let watched_dirs = config.watched_skill_dirs.clone();
    let gateway = McpGateway::new(db, config, vault)?;
    {
        let cfg = gateway.config_snapshot();
        let enabled_ids = gateway.enabled_plugin_ids();
        let _ = gateway
            .db()
            .apply_skill_overrides_for_enabled_plugins(&cfg.skill_overrides, &enabled_ids);
    }

    // One-time migration: nothing is enabled unless the user enabled it.
    {
        let cfg = gateway.config_snapshot();
        if !cfg.skills_default_off_applied {
            if let Ok(off) = gateway
                .db()
                .disable_skills_without_true_override(&cfg.skill_overrides)
            {
                if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                    for q in &off {
                        let _ = waystone_skills::unproject_all_for_skill(gateway.db(), q);
                    }
                }
            }
            let _ = gateway.update_config(|c| c.skills_default_off_applied = true);
        }
    }

    // Keep the user's skill enable/disable choices when the file watcher re-indexes folders.
    let skill_watcher = {
        let gw_w = Arc::clone(&gateway);
        start_skill_watcher_with_callback(
            gateway.db().clone(),
            watched_dirs,
            Some(Arc::new(move || {
                let cfg = gw_w.config_snapshot();
                let enabled_ids = gw_w.enabled_plugin_ids();
                let _ = gw_w
                    .db()
                    .apply_skill_overrides_for_enabled_plugins(&cfg.skill_overrides, &enabled_ids);
                gw_w.notify_ui_refresh();
            })),
        )
    };

    if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
        // Restore/repair the Waystone entry of every client the user connected
        // (changed port, moved exe, entry removed) before syncing guidance files.
        if let Ok(exe) = std::env::current_exe() {
            let cfg = gateway.config_snapshot();
            let actions =
                waystone_agents::heal_connected_agents(&cfg, &gateway.enabled_manifests(), &exe);
            let mark: Vec<String> = actions
                .iter()
                .filter(|(_, a)| *a == waystone_agents::HealAction::MarkConnected)
                .map(|(k, _)| k.as_str().to_string())
                .collect();
            for (kind, action) in &actions {
                match action {
                    waystone_agents::HealAction::Rewritten(why) => {
                        tracing::info!("Healed client {}: {why}", kind.as_str());
                    }
                    waystone_agents::HealAction::Failed(err) => {
                        tracing::warn!("Failed to heal client {}: {err}", kind.as_str());
                    }
                    waystone_agents::HealAction::MarkConnected => {}
                }
            }
            if !mark.is_empty() {
                let _ = gateway.update_config(|c| {
                    for k in &mark {
                        c.agent_prefs.entry(k.clone()).or_default().connected = Some(true);
                    }
                });
            }
        }
        let gw_sync = Arc::clone(&gateway);
        gateway.set_on_plugins_changed(move || {
            let _ = waystone_agents::sync_connected_agent_routers(
                &gw_sync.config_snapshot(),
                &gw_sync.enabled_manifests(),
            );
            let _ = waystone_skills::sync_all_active_skill_projections(
                gw_sync.db(),
                gw_sync.skills(),
            );
        });
        let _ = waystone_agents::sync_connected_agent_routers(
            &gateway.config_snapshot(),
            &gateway.enabled_manifests(),
        );
    }

    // Bounded 2-thread Tokio runtime keeps RAM low on multi-core Windows PCs.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;

    let gw_srv = Arc::clone(&gateway);
    let log_rotator = daily_logger.clone();
    let handles = rt.block_on(async move {
        gw_srv.spawn_idle_reaper();
        if let Some(logger) = log_rotator {
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(300));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    logger.rotate_if_needed();
                }
            });
        }
        {
            let gw_warm = Arc::clone(&gw_srv);
            tokio::spawn(async move { gw_warm.warm_keep_warm_plugins().await });
        }
        if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
            let gw_proj = Arc::clone(&gw_srv);
            tokio::task::spawn_blocking(move || {
                let _ = waystone_skills::sync_all_active_skill_projections(
                    gw_proj.db(),
                    gw_proj.skills(),
                );
            });
            let gw_mon = Arc::clone(&gw_srv);
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(15));
                // Skip initial immediate tick (already synced synchronously above).
                interval.tick().await;
                loop {
                    interval.tick().await;
                    let cfg = gw_mon.config_snapshot();
                    let enabled = gw_mon.enabled_manifests();
                    let res = tokio::task::spawn_blocking(move || {
                        waystone_agents::sync_connected_agent_routers_report(&cfg, &enabled)
                    })
                    .await;
                    if let Ok(Ok(report)) = res {
                        if report.changed_agents > 0 {
                            tracing::info!(
                                "Guidance monitor healed/updated {} connected client(s)",
                                report.changed_agents
                            );
                        }
                    }
                }
            });
        }
        if !startup_links.is_empty() {
            let db_bg = gw_srv.db().clone();
            let gw_links = Arc::clone(&gw_srv);
            let gh_tok = gw_srv.github_token();
            tokio::spawn(async move {
                let _ = update_all_linked_skills_with_token(&db_bg, &startup_links, gh_tok.as_deref())
                    .await;
                let _ = db_bg.apply_skill_overrides_for_enabled_plugins(
                    &gw_links.config_snapshot().skill_overrides,
                    &gw_links.enabled_plugin_ids(),
                );
                gw_links.notify_ui_refresh();
            });
        }
        waystone_server::serve_localhost(gw_srv, port).await
    });
    let handles = match handles {
        Ok(h) => h,
        Err(err) => {
            let msg = format!(
                "Waystone could not listen on 127.0.0.1:{port}.\n\n{err}\n\nAnother program is probably using this port. Close it, or start Waystone with --port <number> / change the port in config.toml."
            );
            if mode == "daemon" {
                tracing::error!("{msg}");
                eprintln!("{msg}");
            } else {
                platform::show_fatal_error("Waystone could not start", &msg);
            }
            return Err(err);
        }
    };

    if mode == "daemon" {
        let _keep_watcher_alive = skill_watcher;
        tracing::info!("Waystone daemon listening on http://127.0.0.1:{port}");
        let mut server_task = handles.task;
        let shutdown_tx = handles.shutdown_tx;
        rt.block_on(async {
            #[cfg(unix)]
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    tracing::info!("Waystone daemon received Ctrl+C; shutting down");
                }
                _ = async {
                    #[cfg(unix)]
                    if let Some(ref mut s) = sigterm {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                    #[cfg(not(unix))]
                    std::future::pending::<()>().await;
                } => {
                    tracing::info!("Waystone daemon received SIGTERM; shutting down");
                }
                _ = &mut server_task => {}
            }
            let _ = shutdown_tx.send(true);
            gateway.shutdown_all().await;
        });
        return Ok(());
    }

    let start_minimized = cli.start_minimized;
    let show_rx = handles.show_events.subscribe();
    let oauth_rx = handles.oauth_events.subscribe();
    let res = gui::run_gui(
        gateway,
        rt.handle().clone(),
        show_rx,
        oauth_rx,
        skill_watcher,
        start_minimized,
    );
    handles.shutdown();
    res
}

#[cfg(windows)]
fn has_enforced_redirection_trust() -> bool {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetProcessMitigationPolicy, ProcessRedirectionTrustPolicy,
    };
    unsafe {
        // PROCESS_MITIGATION_REDIRECTION_TRUST_POLICY is a single ULONG bitfield
        // where bit 0 is EnforceRedirectionTrust.
        let mut flags: u32 = 0;
        let ok = GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessRedirectionTrustPolicy,
            &mut flags as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>(),
        );
        ok.is_ok() && (flags & 1) != 0
    }
}

#[cfg(windows)]
fn relaunch_without_redirection_guard() -> bool {
    if !has_enforced_redirection_trust() {
        return false;
    }
    let marker = std::env::temp_dir().join("waystone-rg-respawn.lock");
    if let Ok(meta) = std::fs::metadata(&marker) {
        if let Ok(modified) = meta.modified() {
            if modified.elapsed().is_ok_and(|d| d < Duration::from_secs(15)) {
                return false;
            }
        }
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let _ = std::fs::write(&marker, b"1");
    std::process::Command::new("explorer.exe")
        .arg(&exe)
        .spawn()
        .is_ok()
}

fn attach_parent_console() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn print_cli_help() {
    println!(
        "Waystone v{} — Skill & MCP Gateway\n\n\
         USAGE:\n\
           waystone [COMMAND] [--port <PORT>]\n\n\
         COMMANDS:\n\
           gui (default)           Launch desktop dashboard & gateway\n\
           daemon                  Run headless gateway daemon\n\
           stdio                   Run stdio MCP bridge\n\
           status                  Query running gateway /health status\n\
           doctor                  Run configuration, database, vault & client checks\n\
           export-diagnostics [p]  Write redacted diagnostics ZIP archive\n\
           sync-routers            Sync connected AI client router skills & rules\n\
           --version, -V           Print version\n\
           --help, -h              Print this help",
        CURRENT_RELEASE_VERSION
    );
}

fn run_cli_status(port_override: Option<u16>) -> Result<()> {
    let cfg = AppConfig::load_or_default();
    let port = port_override.unwrap_or_else(|| cfg.effective_port());
    let url = format!("http://127.0.0.1:{port}/health");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let resp = rt.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;
        client.get(&url).send().await?.text().await
    });
    match resp {
        Ok(body) => {
            println!("Waystone gateway is running on port {port}: {body}");
            Ok(())
        }
        Err(err) => {
            println!("Waystone gateway is not reachable on port {port}: {err}");
            std::process::exit(1);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedCliArgs {
    mode: String,
    port_override: Option<u16>,
    export_out: Option<std::path::PathBuf>,
    start_minimized: bool,
}

fn parse_port_value(raw: &str) -> Result<u16> {
    let trimmed = raw.trim();
    match trimmed.parse::<u16>() {
        Ok(p) if p >= 1 => Ok(p),
        _ => anyhow::bail!("Invalid --port value '{raw}': expected an integer between 1 and 65535"),
    }
}

fn parse_cli_args(args: &[String]) -> Result<ParsedCliArgs> {
    let mut mode: Option<String> = None;
    let mut port_override: Option<u16> = None;
    let mut export_out: Option<std::path::PathBuf> = None;
    let mut start_minimized = false;

    let mut i = 1usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--port" {
            let Some(val) = args.get(i + 1) else {
                anyhow::bail!("Missing value for --port (expected an integer between 1 and 65535)");
            };
            port_override = Some(parse_port_value(val)?);
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--port=") {
            port_override = Some(parse_port_value(val)?);
            i += 1;
            continue;
        }
        if arg == "--minimized" {
            start_minimized = true;
            i += 1;
            continue;
        }
        if mode.is_none() {
            mode = Some(arg.clone());
        } else if mode.as_deref() == Some("export-diagnostics")
            && export_out.is_none()
            && !arg.starts_with('-')
        {
            export_out = Some(std::path::PathBuf::from(arg));
        }
        i += 1;
    }

    Ok(ParsedCliArgs {
        mode: mode.unwrap_or_else(|| "gui".to_string()),
        port_override,
        export_out,
        start_minimized,
    })
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
            let ts = chrono::Utc::now().to_rfc3339();
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("unnamed");
            let line = format!("[{ts}] thread={name} {info}");
            logging::append_crash_log(&line);
            logging::append_error_log("panic", &line);
        }
        default_hook(info);
    }));
}

async fn try_activate_existing_instance_async(port: u16, auth_token: Option<&str>) -> bool {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_millis(600))
        .build()
    else {
        return false;
    };
    let health_url = format!("http://127.0.0.1:{port}/health");
    let Ok(resp) = client.get(&health_url).send().await else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(health_json) = resp.json::<serde_json::Value>().await else {
        return false;
    };
    if health_json.get("name").and_then(|v| v.as_str()) != Some("Waystone") {
        return false;
    }

    let show_url = format!("http://127.0.0.1:{port}/app/show");
    let mut show_req = client.post(&show_url);
    if let Some(tok) = auth_token {
        show_req = show_req.header("Authorization", format!("Bearer {tok}"));
    }
    let Ok(resp) = show_req.send().await else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(body) = resp.json::<serde_json::Value>().await else {
        return false;
    };
    if body.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        return true;
    }
    let headless = body
        .get("headless")
        .and_then(|h| h.as_bool())
        .unwrap_or(false);
    if headless {
        // A windowless daemon owns the port: stop it and start the real app.
        let down = format!("http://127.0.0.1:{port}/app/shutdown");
        let mut down_req = client.post(&down);
        if let Some(tok) = auth_token {
            down_req = down_req.header("Authorization", format!("Bearer {tok}"));
        }
        let _ = down_req.send().await;
        for _ in 0..25 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if client.get(&health_url).send().await.is_err() {
                return false;
            }
        }
    }
    false
}

fn try_activate_existing_instance(port: u16) -> bool {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(_) => return false,
    };
    let auth_token = std::env::var("WAYSTONE_LOCAL_AUTH_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    rt.block_on(try_activate_existing_instance_async(
        port,
        auth_token.as_deref(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svec(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_cli_args_validates_port_and_export_diagnostics_flags() {
        let p = parse_cli_args(&svec(&["waystone", "export-diagnostics", "--port", "19000"])).unwrap();
        assert_eq!(p.mode, "export-diagnostics");
        assert_eq!(p.port_override, Some(19000));
        assert_eq!(p.export_out, None);

        let p2 = parse_cli_args(&svec(&[
            "waystone",
            "export-diagnostics",
            "--port=19001",
            "diag.zip",
        ]))
        .unwrap();
        assert_eq!(p2.port_override, Some(19001));
        assert_eq!(p2.export_out, Some(std::path::PathBuf::from("diag.zip")));

        let p3 = parse_cli_args(&svec(&["waystone", "--minimized", "--port=18999"])).unwrap();
        assert_eq!(p3.mode, "gui");
        assert_eq!(p3.port_override, Some(18999));
        assert!(p3.start_minimized);

        assert!(parse_cli_args(&svec(&["waystone", "--port", "0"])).is_err());
        assert!(parse_cli_args(&svec(&["waystone", "--port", "abc"])).is_err());
        assert!(parse_cli_args(&svec(&["waystone", "--port"])).is_err());
        assert!(parse_cli_args(&svec(&["waystone", "--port=99999"])).is_err());
    }

    #[tokio::test]
    async fn try_activate_existing_instance_verifies_waystone_health_and_show_ok() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 1. Non-Waystone /health -> returns false
        let l1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port1 = l1.local_addr().unwrap().port();
        let t1 = tokio::spawn(async move {
            if let Ok((mut s, _)) = l1.accept().await {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf).await;
                let body = r#"{"name":"OtherApp"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        assert!(!try_activate_existing_instance_async(port1, None).await);
        t1.await.unwrap();

        // 2. Waystone /health OK, but /app/show returns 401 -> returns false (never silently exits 0!)
        let l2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port2 = l2.local_addr().unwrap().port();
        let t2 = tokio::spawn(async move {
            for (status, body) in [
                ("200 OK", r#"{"status":"ok","name":"Waystone"}"#),
                ("401 Unauthorized", "Unauthorized"),
            ] {
                if let Ok((mut s, _)) = l2.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            }
        });
        assert!(!try_activate_existing_instance_async(port2, None).await);
        t2.await.unwrap();

        // 3. Waystone /health OK + /app/show checks Bearer token and returns {"ok": true} -> returns true
        let l3 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port3 = l3.local_addr().unwrap().port();
        let t3 = tokio::spawn(async move {
            let mut saw_auth = false;
            for step in 0..2 {
                if let Ok((mut s, _)) = l3.accept().await {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if step == 1 && req.contains("Bearer tok123") {
                        saw_auth = true;
                    }
                    let body = if step == 0 {
                        r#"{"status":"ok","name":"Waystone"}"#
                    } else if saw_auth {
                        r#"{"ok":true}"#
                    } else {
                        r#"{"ok":false}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            }
            saw_auth
        });
        assert!(try_activate_existing_instance_async(port3, Some("tok123")).await);
        assert!(t3.await.unwrap());
    }
}
