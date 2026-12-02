pub mod mcp_routes;
pub mod oauth_routes;
pub mod skill_routes;

use anyhow::Result;
use axum::routing::get;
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
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .merge(mcp_routes::router())
        .merge(skill_routes::router())
        .merge(oauth_routes::router())
        .with_state(state)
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
        "port": cfg.port,
        "enabled_plugins": enabled.len(),
        "indexed_tools": indexed_tools,
        "indexed_skills": skill_stats.as_ref().map(|s| s.total_skills).unwrap_or(0),
        "skill_owners": skill_stats.as_ref().map(|s| s.total_owners).unwrap_or(0),
    }))
}

pub async fn serve_localhost(gateway: Arc<McpGateway>, port: u16) -> Result<(SocketAddr, broadcast::Sender<String>, tokio::task::JoinHandle<()>)> {
    let (tx, _) = broadcast::channel(32);
    let state = AppState {
        gateway,
        oauth_events: tx.clone(),
    };
    let app = build_router(state);
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse()?;
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;

    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::error!("Waystone HTTP server stopped: {err}");
        }
    });

    Ok((local_addr, tx, handle))
}
