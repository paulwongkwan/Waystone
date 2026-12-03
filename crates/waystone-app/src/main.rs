#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod gui;
mod platform;
mod stdio_bridge;
mod tray;
mod updater;

pub const CURRENT_RELEASE_VERSION: &str = "0.1.0-beta.5";

use anyhow::Result;
use std::sync::Arc;
use std::time::Duration;
use waystone_core::{AppConfig, Database, SecretVault};
use waystone_mcp::McpGateway;
use waystone_skills::{
    start_skill_watcher, sync_skill_directories, update_all_linked_skills_with_token,
};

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
    let skill_watcher = start_skill_watcher(db.clone(), config.watched_skill_dirs.clone());
    let startup_links = config.linked_skill_urls.clone();

    let gateway = McpGateway::new(db, config, vault)?;
    if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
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
    let handles = rt.block_on(async move {
        gw_srv.spawn_idle_reaper();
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
            let gh_tok = gw_srv.github_token();
            tokio::spawn(async move {
                let _ = update_all_linked_skills_with_token(&db_bg, &startup_links, gh_tok.as_deref())
                    .await;
            });
        }
        waystone_server::serve_localhost(gw_srv, port).await
    })?;

    if mode == "daemon" {
        let _keep_watcher_alive = skill_watcher;
        tracing::info!("Waystone daemon listening on http://127.0.0.1:{port}");
        rt.block_on(async {
            loop {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
        return Ok(());
    }

    let start_minimized = args.iter().any(|a| a == "--minimized");
    let show_rx = handles.show_events.subscribe();
    let oauth_rx = handles.oauth_events.subscribe();
    gui::run_gui(
        gateway,
        rt.handle().clone(),
        show_rx,
        oauth_rx,
        skill_watcher,
        start_minimized,
    )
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
