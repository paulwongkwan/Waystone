pub mod mcp_routes;
pub mod oauth_routes;
pub mod skill_routes;

use anyhow::Result;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use waystone_mcp::McpGateway;

#[derive(Clone)]
pub struct AppState {
    pub gateway: Arc<McpGateway>,
    pub oauth_events: broadcast::Sender<String>,
    pub show_events: broadcast::Sender<()>,
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .route("/app/show", post(show_window_handler))
        .route("/app/shutdown", post(shutdown_headless_handler))
        .merge(mcp_routes::router())
        .merge(skill_routes::router())
        .merge(oauth_routes::router())
        .with_state(state)
}

async fn show_window_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Json<serde_json::Value> {
    // A headless daemon has no window subscriber: tell the caller so it can take over.
    if state.show_events.receiver_count() == 0 {
        return Json(json!({ "ok": false, "headless": true }));
    }
    let _ = state.show_events.send(());
    Json(json!({ "ok": true }))
}

/// Lets a starting GUI replace a headless background daemon (spawned by a stdio client bridge).
/// Refuses when a window is attached.
async fn shutdown_headless_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Json<serde_json::Value> {
    if state.show_events.receiver_count() > 0 {
        return Json(json!({ "ok": false, "headless": false }));
    }
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        std::process::exit(0);
    });
    Json(json!({ "ok": true, "headless": true }))
}

async fn health_handler(axum::extract::State(state): axum::extract::State<AppState>) -> Json<serde_json::Value> {
    let cfg = state.gateway.config_snapshot();
    let enabled = state.gateway.enabled_plugin_ids();
    let indexed_tools = state.gateway.db().count_tools_for_plugins(&enabled).unwrap_or(0);
    let skill_stats = state.gateway.skills().get_stats().ok();

    Json(json!({
        "status": "ok",
        "name": "Waystone",
        "version": env!("CARGO_PKG_VERSION"),
        "port": cfg.effective_port(),
        "enabled_plugins": enabled.len(),
        "indexed_tools": indexed_tools,
        "indexed_skills": skill_stats.as_ref().map(|s| s.total_skills).unwrap_or(0),
        "skill_owners": skill_stats.as_ref().map(|s| s.total_owners).unwrap_or(0),
    }))
}

pub struct ServerHandles {
    pub addr: SocketAddr,
    pub oauth_events: broadcast::Sender<String>,
    pub show_events: broadcast::Sender<()>,
    pub task: tokio::task::JoinHandle<()>,
}

pub async fn serve_localhost(gateway: Arc<McpGateway>, port: u16) -> Result<ServerHandles> {
    let (oauth_tx, _) = broadcast::channel(32);
    let (show_tx, _) = broadcast::channel(16);
    let state = AppState {
        gateway,
        oauth_events: oauth_tx.clone(),
        show_events: show_tx.clone(),
    };
    let app = build_router(state);
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse()?;
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;

    let task = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::error!("Waystone HTTP server stopped: {err}");
        }
    });

    Ok(ServerHandles {
        addr: local_addr,
        oauth_events: oauth_tx,
        show_events: show_tx,
        task,
    })
}
