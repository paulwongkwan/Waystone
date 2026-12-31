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

const LOCAL_AUTH_VAULT_KEY: &str = "waystone_local_auth_token";

impl AppState {
    pub fn new(
        gateway: Arc<McpGateway>,
        oauth_events: broadcast::Sender<String>,
        show_events: broadcast::Sender<()>,
    ) -> Self {
        let (shutdown_tx, _) = watch::channel(false);
        let local_auth_token = std::env::var("WAYSTONE_LOCAL_AUTH_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if gateway.config_snapshot().require_local_auth {
                    if let Some(existing) = gateway
                        .vault()
                        .get(LOCAL_AUTH_VAULT_KEY)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                    {
                        Some(existing)
                    } else {
                        let generated = uuid::Uuid::new_v4().to_string();
                        if let Err(err) = gateway.vault().set(LOCAL_AUTH_VAULT_KEY, &generated) {
                            tracing::warn!(
                                "Failed to persist generated local auth token to SecretVault: {err}"
                            );
                        }
                        Some(generated)
                    }
                } else {
                    None
                }
            });
        let sessions = Arc::new(mcp_routes::SessionRegistry::new());
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mut plugins_rx = gateway.subscribe_plugins_changed();
            let mut shutdown_rx = shutdown_tx.subscribe();
            let sessions_bg = Arc::clone(&sessions);
            handle.spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        res = shutdown_rx.wait_for(|&v| v) => {
                            let _ = res;
                            break;
                        }
                        recv = plugins_rx.recv() => {
                            match recv {
                                Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                    sessions_bg.publish_list_changed();
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }
            });
        }
        Self {
            gateway,
            oauth_events,
            show_events,
            shutdown_tx,
            local_auth_token,
            sessions,
        }
    }
}

fn is_allowed_host(headers: &HeaderMap) -> bool {
    let Some(host_val) = headers.get(header::HOST) else {
        return true;
    };
    let Ok(host_raw) = host_val.to_str() else {
        return false;
    };
    let host = host_raw.trim();
    if host.is_empty() || host.contains('@') {
        return false;
    }
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let expected = match authority.port() {
        Some(port) => format!("{}:{}", authority.host(), port.as_str()),
        None => authority.host().to_string(),
    };
    if !host.eq_ignore_ascii_case(&expected) {
        return false;
    }
    matches!(
        authority.host().to_ascii_lowercase().as_str(),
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
    if !mcp_routes::is_allowed_origin(req.headers()) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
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
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024))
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
    local_auth_token: Option<String>,
}

impl ServerHandles {
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub fn local_auth_token(&self) -> Option<&str> {
        self.local_auth_token.as_deref()
    }
}

pub async fn serve_localhost(gateway: Arc<McpGateway>, port: u16) -> Result<ServerHandles> {
    let (oauth_tx, _) = broadcast::channel(32);
    let (show_tx, _) = broadcast::channel(16);
    let state = AppState::new(gateway, oauth_tx.clone(), show_tx.clone());
    let local_auth_token = state.local_auth_token.clone();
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
        local_auth_token,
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

    #[test]
    fn is_allowed_host_fails_closed_on_invalid_utf8_and_malformed_authorities() {
        let mut h = HeaderMap::new();
        assert!(is_allowed_host(&h)); // absent Host allowed

        for ok_host in ["localhost", "localhost:47200", "127.0.0.1:47200", "[::1]:47200", "[::1]"] {
            h.insert(header::HOST, ok_host.parse().unwrap());
            assert!(is_allowed_host(&h), "expected allowed: {ok_host}");
        }

        for bad_host in [
            "[::1].evil.com",
            "localhost:80@evil.com",
            "evil.com",
            "localhost.evil.com:47200",
            "",
        ] {
            h.insert(header::HOST, bad_host.parse().unwrap());
            assert!(!is_allowed_host(&h), "expected rejected: {bad_host}");
        }

        // Non-UTF-8 bytes in Host header must fail closed
        h.insert(
            header::HOST,
            axum::http::HeaderValue::from_bytes(b"local\xffhost").unwrap(),
        );
        assert!(!is_allowed_host(&h));
    }

    #[tokio::test]
    async fn require_local_auth_persists_token_in_vault_and_exposes_it_on_handles() {
        let dir = tempfile::tempdir().unwrap();
        let vault_path = dir.path().join("secrets.bin");
        let db1 = Database::open_in_memory().unwrap();
        let vault1 = SecretVault::open_path(vault_path.clone()).unwrap();
        let cfg = AppConfig {
            require_local_auth: true,
            ..Default::default()
        };
        let gw1 = McpGateway::new(db1, cfg.clone(), vault1).unwrap();
        let h1 = serve_localhost(gw1, 0).await.unwrap();
        let tok1 = h1
            .local_auth_token()
            .expect("expected generated local auth token")
            .to_string();
        assert!(!tok1.is_empty());
        h1.shutdown();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), h1.task).await;

        // Re-opening with same vault reuses the persisted token (unless env overrides)
        let db2 = Database::open_in_memory().unwrap();
        let vault2 = SecretVault::open_path(vault_path).unwrap();
        let gw2 = McpGateway::new(db2, cfg, vault2).unwrap();
        let h2 = serve_localhost(gw2, 0).await.unwrap();
        assert_eq!(h2.local_auth_token(), Some(tok1.as_str()));
        h2.shutdown();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), h2.task).await;
    }

    #[tokio::test]
    async fn serve_localhost_shuts_down_promptly_with_active_sse_client() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault).unwrap();
        let handles = serve_localhost(gw, 0).await.unwrap();

        let client = reqwest::Client::new();
        let resp = client
            .get(format!("http://{}/mcp", handles.addr))
            .header("accept", "text/event-stream")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);

        // Keep SSE response open while shutting down the server
        let _keep_open = resp;
        handles.shutdown();
        tokio::time::timeout(std::time::Duration::from_secs(2), handles.task)
            .await
            .expect("server hung waiting for active SSE stream to close")
            .unwrap();
    }
}
