#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gui;
mod stdio_bridge;
mod tray;

use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;
use waystone_core::{AppConfig, Database, SecretVault};
use waystone_mcp::McpGateway;
use waystone_skills::{start_skill_watcher, sync_skill_directories};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("gui");
    let port_override = args
        .iter()
        .position(|a| a == "--port")
        .and_then(|pos| args.get(pos + 1))
        .and_then(|s| s.parse::<u16>().ok());

    if mode == "stdio" {
        return stdio_bridge::run_stdio_bridge(port_override);
    }

    let mut config = AppConfig::load_or_default();
    if let Some(p) = port_override {
        config.port = p;
    }
    let port = config.port;

    // Single-instance check for GUI mode: if Waystone is already running on this port,
    // ask it to restore & focus its window in the Taskbar and exit cleanly.
    if mode != "daemon" && try_activate_existing_instance(port) {
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let db = Database::open_default()?;
    let vault = SecretVault::open_default()?;
    let _ = sync_skill_directories(&db, &config.watched_skill_dirs);
    let _watcher = start_skill_watcher(db.clone(), config.watched_skill_dirs.clone());
    let startup_links = config.linked_skill_urls.clone();

    let gateway = McpGateway::new(db, config, vault)?;

    // Bounded 2-thread Tokio runtime keeps RAM low on multi-core Windows PCs.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;

    let gw_srv = Arc::clone(&gateway);
    let handles = rt.block_on(async move {
        gw_srv.spawn_idle_reaper();
        if !startup_links.is_empty() {
            let db_bg = gw_srv.db().clone();
            tokio::spawn(async move {
                let _ = waystone_skills::update_all_linked_skills(&db_bg, &startup_links).await;
            });
        }
        waystone_server::serve_localhost(gw_srv, port).await
    })?;

    if mode == "daemon" {
        tracing::info!("Waystone daemon listening on http://127.0.0.1:{port}");
        rt.block_on(async {
            loop {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
        return Ok(());
    }

    let show_rx = handles.show_events.subscribe();
    gui::run_gui(gateway, rt.handle().clone(), show_rx)
}

fn try_activate_existing_instance(port: u16) -> bool {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(_) => return false,
    };
    rt.block_on(async move {
        let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_millis(400))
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
        let show_url = format!("http://127.0.0.1:{port}/app/show");
        let _ = client.post(&show_url).send().await;
        true
    })
}
