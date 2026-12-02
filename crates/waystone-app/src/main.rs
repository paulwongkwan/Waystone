#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gui;
mod stdio_bridge;
mod tray;

use anyhow::Result;
use std::sync::Arc;
use waystone_core::{AppConfig, Database, SecretVault};
use waystone_mcp::McpGateway;
use waystone_skills::{start_skill_watcher, sync_skill_directories};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("gui");

    if mode == "stdio" {
        return stdio_bridge::run_stdio_bridge();
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let mut config = AppConfig::load_or_default();
    if let Some(pos) = args.iter().position(|a| a == "--port") {
        if let Some(p) = args.get(pos + 1).and_then(|s| s.parse::<u16>().ok()) {
            config.port = p;
        }
    }
    let port = config.port;

    let db = Database::open_default()?;
    let vault = SecretVault::open_default()?;
    let _ = sync_skill_directories(&db, &config.watched_skill_dirs);
    let _watcher = start_skill_watcher(db.clone(), config.watched_skill_dirs.clone());

    let gateway = McpGateway::new(db, config, vault)?;

    // Bounded 2-thread Tokio runtime keeps RAM low on multi-core Windows PCs.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;

    let gw_srv = Arc::clone(&gateway);
    rt.block_on(async move {
        gw_srv.spawn_idle_reaper();
        let (_addr, _tx, _handle) = waystone_server::serve_localhost(gw_srv, port).await?;
        Ok::<(), anyhow::Error>(())
    })?;

    if mode == "daemon" {
        tracing::info!("Waystone daemon listening on http://127.0.0.1:{port}");
        rt.block_on(async {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            }
        });
        return Ok(());
    }

    gui::run_gui(gateway, rt.handle().clone())
}
