pub mod mcp_routes;
pub mod oauth_routes;
pub mod skill_routes;

use anyhow::Result;
use axum::extract::{Path, Request, State as AxumState};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, watch};
use waystone_mcp::McpGateway;

#[derive(Clone)]
pub struct AppState {
    pub gateway: Arc<McpGateway>,
    pub oauth_events: broadcast::Sender<String>,
    pub show_events: broadcast::Sender<()>,
    pub shutdown_tx: watch::Sender<bool>,
    pub local_auth_token: Option<String>,
    pub sessions: Arc<mcp_routes::SessionRegistry>,
}

impl AppState {
    pub fn new(
        gateway: Arc<McpGateway>,
        oauth_events: broadcast::Sender<String>,
        show_events: broadcast::Sender<()>,
    ) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        let local_auth_token = std::env::var("WAYSTONE_LOCAL_AUTH_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                if gateway.config_snapshot().require_local_auth {
                    Some(uuid::Uuid::new_v4().to_string())
                } else {
                    None
                }
            });
        Self {
            gateway,
            oauth_events,
            show_events,
            shutdown_tx,
            local_auth_token,
            sessions: Arc::new(mcp_routes::SessionRegistry::new()),
        }
    }
}

fn is_allowed_host(headers: &HeaderMap) -> bool {
    let Some(host_raw) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = host_raw.trim();
    if host.is_empty() {
        return false;
    }
    let host_no_port = if host.starts_with('[') {
        host.split(']')
            .next()
            .map(|s| format!("{s}]"))
            .unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or("").to_string()
    };
    matches!(
        host_no_port.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "[::1]"
    )
}

async fn security_middleware(
    AxumState(state): AxumState<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if !is_allowed_host(req.headers()) {
        return (StatusCode::FORBIDDEN, "Forbidden Host").into_response();
    }
    let path = req.uri().path();
    let requires_auth = !matches!(path, "/health" | "/oauth/callback");
    if requires_auth {
        if let Some(ref expected) = state.local_auth_token {
            let provided = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .map(str::trim)
                .unwrap_or("");
            if provided != expected {
                return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
            }
        }
    }
    next.run(req).await
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health_handler))
        .route("/api/metrics", get(metrics_handler))
        .route("/app/show", post(show_window_handler))
        .route("/app/shutdown", post(shutdown_headless_handler))
        .route("/api/plugins/{plugin_id}/refresh", post(refresh_plugin_handler))
        .merge(mcp_routes::router())
        .merge(skill_routes::router())
        .merge(oauth_routes::router())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_middleware,
        ))
        .with_state(state)
}

async fn show_window_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: HeaderMap,
) -> Response {
    if !mcp_routes::is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }
    // A headless daemon has no window subscriber: tell the caller so it can take over.
    if state.show_events.receiver_count() == 0 {
        return Json(json!({ "ok": false, "headless": true })).into_response();
    }
    let _ = state.show_events.send(());
    Json(json!({ "ok": true })).into_response()
}

/// Lets a starting GUI replace a headless background daemon (spawned by a stdio client bridge).
/// Refuses when a window is attached.
async fn shutdown_headless_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: HeaderMap,
) -> Response {
    if !mcp_routes::is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }
    if state.show_events.receiver_count() > 0 {
        return Json(json!({ "ok": false, "headless": false })).into_response();
    }
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        state.gateway.shutdown_all().await;
        let _ = state.shutdown_tx.send(true);
    });
    Json(json!({ "ok": true, "headless": true })).into_response()
}

async fn metrics_handler(AxumState(state): AxumState<AppState>) -> Json<serde_json::Value> {
    Json(state.gateway.metrics().snapshot())
}

async fn refresh_plugin_handler(
    AxumState(state): AxumState<AppState>,
    Path(plugin_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !mcp_routes::is_allowed_origin(&headers) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "plugin_id": plugin_id,
                "error": "Disallowed Origin"
            })),
        )
            .into_response();
    }
    match state.gateway.refresh_plugin_tools(&plugin_id).await {
        Ok(count) => {
            state.gateway.notify_plugins_changed();
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "plugin_id": plugin_id,
                    "indexed_tools": count
                })),
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "plugin_id": plugin_id,
                "error": err.to_string()
            })),
        )
            .into_response(),
    }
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
    pub shutdown_tx: watch::Sender<bool>,
    pub task: tokio::task::JoinHandle<()>,
}

impl ServerHandles {
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

pub async fn serve_localhost(gateway: Arc<McpGateway>, port: u16) -> Result<ServerHandles> {
    let (oauth_tx, _) = broadcast::channel(32);
    let (show_tx, _) = broadcast::channel(16);
    let state = AppState::new(gateway, oauth_tx.clone(), show_tx.clone());
    let shutdown_tx = state.shutdown_tx.clone();
    let mut shutdown_rx = shutdown_tx.subscribe();
    let app = build_router(state);
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse()?;
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;

    let task = tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = shutdown_rx.wait_for(|&v| v).await;
        });
        if let Err(err) = server.await {
            tracing::error!("Waystone HTTP server stopped: {err}");
        }
    });

    Ok(ServerHandles {
        addr: local_addr,
        oauth_events: oauth_tx,
        show_events: show_tx,
        shutdown_tx,
        task,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use waystone_core::{AppConfig, Database, SecretVault};

    #[tokio::test]
    async fn refresh_plugin_route_rejects_unknown_plugin_and_disallowed_origin() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault).unwrap();
        let (oauth_tx, _) = broadcast::channel(1);
        let (show_tx, _) = broadcast::channel(1);
        let state = AppState::new(gw, oauth_tx, show_tx);

        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(axum::http::header::ORIGIN, "https://evil.example".parse().unwrap());
        let forbidden = refresh_plugin_handler(
            AxumState(state.clone()),
            Path("google-chat".into()),
            bad_headers,
        )
        .await;
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

        let response = refresh_plugin_handler(
            AxumState(state),
            Path("missing-plugin".into()),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn serve_localhost_shuts_down_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault).unwrap();
        let handles = serve_localhost(gw, 0).await.unwrap();
        handles.shutdown();
        tokio::time::timeout(std::time::Duration::from_secs(2), handles.task)
            .await
            .expect("server did not shut down in time")
            .unwrap();
    }
}
