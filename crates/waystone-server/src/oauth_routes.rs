use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;

use crate::AppState;

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn html_response(status: StatusCode, body: String) -> Response {
    let mut resp = (status, Html(body)).into_response();
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("DENY"),
    );
    resp
}

pub fn router() -> Router<AppState> {
    Router::new().route("/oauth/callback", get(oauth_callback_handler))
}

#[derive(Debug, Deserialize)]
struct OAuthCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

async fn oauth_callback_handler(
    State(state): State<AppState>,
    Query(q): Query<OAuthCallbackQuery>,
) -> Response {
    if let Some(err) = q.error {
        let err_esc = html_escape(&err);
        let desc_esc = html_escape(q.error_description.as_deref().unwrap_or(""));
        return html_response(
            StatusCode::BAD_REQUEST,
            format!(
                "<html><body style='font-family:Segoe UI,sans-serif;padding:40px;background:#18181b;color:#f4f4f5'>
                 <h2>Waystone Sign-In Cancelled or Failed</h2>
                 <p>{err_esc}: {desc_esc}</p>
                 <p>You may close this Chrome tab and return to Waystone.</p>
                 </body></html>"
            ),
        );
    }

    let (Some(code), Some(oauth_state)) = (q.code, q.state) else {
        return html_response(
            StatusCode::BAD_REQUEST,
            "<html><body><h3>Missing code or state parameter.</h3></body></html>".into(),
        );
    };

    match state.gateway.complete_oauth_callback(&code, &oauth_state).await {
        Ok((plugin_id, refresh_res)) => {
            let _ = state.oauth_events.send(plugin_id.clone());
            let plugin_esc = html_escape(&plugin_id);
            let detail_line = match refresh_res {
                Ok(count) => format!(
                    "Indexed {count} tool(s) from <code>{plugin_esc}</code> automatically. Waystone has updated in the background; you may close this Chrome tab."
                ),
                Err(ref err) => {
                    let vault_name = if cfg!(windows) {
                        "Windows DPAPI"
                    } else if cfg!(target_os = "macos") {
                        "macOS Keychain"
                    } else {
                        "Linux encrypted vault"
                    };
                    let err_esc = html_escape(&err.to_string());
                    format!(
                        "OAuth token saved ({vault_name}), but automatic tool refresh reported an error: <code>{err_esc}</code>"
                    )
                }
            };
            html_response(
                StatusCode::OK,
                format!(
                    "<html><body style='font-family:Segoe UI,sans-serif;padding:40px;background:#18181b;color:#f4f4f5'>
                     <h2>Signed in to Waystone ({plugin_esc})</h2>
                     <p>{detail_line}</p>
                     </body></html>"
                ),
            )
        }
        Err(err) => {
            let err_esc = html_escape(&err.to_string());
            html_response(
                StatusCode::BAD_REQUEST,
                format!(
                    "<html><body style='font-family:Segoe UI,sans-serif;padding:40px;background:#18181b;color:#f4f4f5'>
                     <h2>Waystone OAuth Error</h2>
                     <p>{err_esc}</p>
                     </body></html>"
                ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::sync::Arc;
    use axum::body::Body;
    use axum::extract::Form;
    use axum::http::{Request, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::{json, Value};
    use tokio::net::TcpListener;
    use tokio::sync::broadcast;
    use tower::ServiceExt;
    use waystone_core::{
        AppConfig, AuthMode, Database, PluginManifest, PluginRuntime, PluginUserConfig, SecretVault,
    };
    use waystone_mcp::McpGateway;

    use crate::{build_router, AppState};

    async fn spawn_mock_oauth_and_mcp_server() -> SocketAddr {
        async fn token_handler(Form(form): Form<HashMap<String, String>>) -> impl IntoResponse {
            assert_eq!(form.get("grant_type").map(String::as_str), Some("authorization_code"));
            assert_eq!(form.get("code").map(String::as_str), Some("mock-auth-code"));
            (
                StatusCode::OK,
                Json(json!({
                    "access_token": "oauth-fresh-token",
                    "refresh_token": "oauth-refresh-token",
                    "token_type": "Bearer",
                    "expires_in": 3600
                })),
            )
        }

        async fn mcp_handler(
            headers: axum::http::HeaderMap,
            Json(req): Json<Value>,
        ) -> impl IntoResponse {
            let auth = headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if auth != "Bearer oauth-fresh-token" {
                return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
            }
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
            match method {
                "initialize" => (
                    StatusCode::OK,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-03-26",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "mock-oauth-mcp", "version": "1.0" }
                        }
                    })),
                )
                    .into_response(),
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                "tools/list" => (
                    StatusCode::OK,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "tools": [{
                                "name": "whoami",
                                "description": "Returns current OAuth identity",
                                "inputSchema": { "type": "object" }
                            }]
                        }
                    })),
                )
                    .into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }

        let app = Router::new()
            .route("/token", post(token_handler))
            .route("/mcp", post(mcp_handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    #[tokio::test]
    async fn oauth_callback_refreshes_tools_clears_error_and_emits_event() {
        let temp = tempfile::tempdir().unwrap();
        let mock_addr = spawn_mock_oauth_and_mcp_server().await;

        let mut cfg = AppConfig {
            port: 0,
            watched_skill_dirs: vec![],
            ..Default::default()
        };
        cfg.plugins.insert(
            "mock-oauth".into(),
            PluginUserConfig {
                enabled: true,
                ..Default::default()
            },
        );
        cfg.custom_plugins.push(PluginManifest {
            id: "mock-oauth".into(),
            name: "Mock OAuth MCP".into(),
            description: "Mock OAuth2 MCP server".into(),
            category: "Testing".into(),
            runtime: PluginRuntime::RemoteHttp {
                url: format!("http://{mock_addr}/mcp"),
                auth_mode: AuthMode::OAuth2 {
                    scopes: vec!["read".into()],
                    client_id: Some("test-client".into()),
                    authorization_endpoint: Some(format!("http://{mock_addr}/authorize")),
                    token_endpoint: Some(format!("http://{mock_addr}/token")),
                },
            },
            default_enabled: true,
            custom: true,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: None,
            secret_required: false,
        });

        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(temp.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, cfg, vault.clone()).unwrap();

        // Prepare OAuth PKCE flow without launching Chrome and extract generated `state`.
        let auth_url = gw
            .oauth()
            .prepare_login_flow(
                "mock-oauth",
                &format!("http://{mock_addr}/mcp"),
                47200,
                &["read".into()],
                Some("test-client"),
                None,
                Some(&format!("http://{mock_addr}/authorize")),
                Some(&format!("http://{mock_addr}/token")),
            )
            .await
            .unwrap();
        let parsed = url::Url::parse(&auth_url).unwrap();
        let state_param = parsed
            .query_pairs()
            .find(|(k, _)| k == "state")
            .map(|(_, v)| v.into_owned())
            .unwrap();

        let (oauth_tx, mut oauth_rx) = broadcast::channel(8);
        let (show_tx, _) = broadcast::channel(4);
        let app = build_router(AppState::new(Arc::clone(&gw), oauth_tx, show_tx));

        let resp = app
            .oneshot(
                Request::builder()
                    .uri(format!("/oauth/callback?code=mock-auth-code&state={state_param}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Broadcast emitted & tools automatically indexed into SQLite without clicking Refresh
        let emitted = oauth_rx.recv().await.unwrap();
        assert_eq!(emitted, "mock-oauth");
        assert!(vault.has_oauth_token("mock-oauth"));
        assert!(gw.last_plugin_error("mock-oauth").is_none());
        let search = gw.search_tools("whoami", Some("mock-oauth"), 5, false).unwrap();
        assert_eq!(search["count"], 1);
    }
}
