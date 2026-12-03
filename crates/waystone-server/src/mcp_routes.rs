use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use waystone_mcp::protocol::JsonRpcRequest;

use crate::AppState;

const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";

/// MCP Streamable HTTP (`2025-03-26`) endpoint exposed at `/mcp`.
pub fn router() -> Router<AppState> {
    Router::new().route(
        "/mcp",
        post(mcp_post_handler)
            .get(mcp_get_handler)
            .delete(mcp_delete_handler),
    )
}

fn is_allowed_origin(headers: &HeaderMap) -> bool {
    let Some(origin_raw) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let trimmed = origin_raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    matches!(
        parsed.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("[::1]")
    )
}

async fn mcp_get_handler(headers: HeaderMap) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }

    let wants_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase().contains("text/event-stream"))
        .unwrap_or(false);

    if wants_sse {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "POST, DELETE")],
        )
            .into_response();
    }

    let tools: Vec<String> = waystone_mcp::gateway::gateway_meta_tools()
        .into_iter()
        .map(|t| t.name)
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "name": "Waystone",
            "protocol": "mcp-streamable-http",
            "version": "2025-03-26",
            "tools": tools
        })),
    )
        .into_response()
}

async fn mcp_delete_handler(headers: HeaderMap) -> StatusCode {
    if !is_allowed_origin(&headers) {
        return StatusCode::FORBIDDEN;
    }
    StatusCode::NO_CONTENT
}

fn with_session_header(mut resp: Response, session_id: Option<&str>) -> Response {
    if let Some(id) = session_id {
        if let Ok(val) = HeaderValue::from_str(id) {
            resp.headers_mut()
                .insert(HeaderName::from_static(MCP_SESSION_ID_HEADER), val);
        }
    }
    resp
}

async fn mcp_post_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }
    let incoming_session = headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if let Some(arr) = payload.as_array() {
        let has_initialize = arr.iter().any(|item| {
            item.get("method")
                .and_then(|m| m.as_str())
                .map(|m| m == "initialize")
                .unwrap_or(false)
        });
        let session_id = incoming_session.or_else(|| {
            if has_initialize {
                Some(uuid::Uuid::new_v4().to_string())
            } else {
                None
            }
        });

        let mut responses = Vec::new();
        for item in arr {
            if let Ok(req) = serde_json::from_value::<JsonRpcRequest>(item.clone()) {
                if let Some(resp) = state.gateway.handle_rpc(req).await {
                    responses.push(resp);
                }
            }
        }
        let resp = if responses.is_empty() {
            StatusCode::ACCEPTED.into_response()
        } else {
            (StatusCode::OK, Json(responses)).into_response()
        };
        return with_session_header(resp, session_id.as_deref());
    }

    match serde_json::from_value::<JsonRpcRequest>(payload) {
        Ok(req) => {
            let is_initialize = req.method == "initialize";
            let session_id = incoming_session.or_else(|| {
                if is_initialize {
                    Some(uuid::Uuid::new_v4().to_string())
                } else {
                    None
                }
            });
            let resp = match state.gateway.handle_rpc(req).await {
                Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
                None => StatusCode::ACCEPTED.into_response(),
            };
            with_session_header(resp, session_id.as_deref())
        }
        Err(err) => {
            let resp = (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                })),
            )
                .into_response();
            with_session_header(resp, incoming_session.as_deref())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tokio::sync::broadcast;
    use tower::ServiceExt;
    use waystone_core::{AppConfig, Database, PluginUserConfig, SecretVault, ToolRecord};
    use waystone_mcp::McpGateway;

    use crate::build_router;

    #[tokio::test]
    async fn mcp_http_route_serves_streamable_http_and_internal_rpc_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.plugins.insert(
            "cloudflare-docs".into(),
            PluginUserConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let gw = McpGateway::new(db.clone(), cfg, vault).unwrap();
        db.replace_plugin_tools(
            "cloudflare-docs",
            &[ToolRecord {
                qualified_name: "cloudflare-docs__search_docs".into(),
                plugin_id: "cloudflare-docs".into(),
                tool_name: "search_docs".into(),
                description: "Search timezone and developer documentation".into(),
                input_schema: serde_json::json!({"type": "object"}),
                updated_at: "2026-12-03T00:00:00Z".into(),
            }],
        )
        .unwrap();
        let (tx, _) = broadcast::channel(8);
        let (show_tx, _) = broadcast::channel(8);
        let app = build_router(AppState {
            gateway: Arc::clone(&gw),
            oauth_events: tx,
            show_events: show_tx,
        });

        // 1. POST /mcp initialize -> 200 OK + Mcp-Session-Id + protocolVersion 2025-03-26
        let init_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(init_resp.status(), StatusCode::OK);
        let session_id = init_resp
            .headers()
            .get(MCP_SESSION_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_string();
        assert!(!session_id.is_empty());
        let init_body = init_resp.into_body().collect().await.unwrap().to_bytes();
        let init_json: serde_json::Value = serde_json::from_slice(&init_body).unwrap();
        assert_eq!(init_json["result"]["protocolVersion"], "2025-03-26");

        // 2. POST /mcp notifications/initialized -> 202 Accepted + echoed Mcp-Session-Id
        let notif_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header(MCP_SESSION_ID_HEADER, session_id.as_str())
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(notif_resp.status(), StatusCode::ACCEPTED);
        assert_eq!(
            notif_resp
                .headers()
                .get(MCP_SESSION_ID_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some(session_id.as_str())
        );

        // 3. POST /mcp tools/call search_tools -> finds cloudflare-docs__search_docs
        let search_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header(MCP_SESSION_ID_HEADER, session_id.as_str())
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_tools","arguments":{"query":"timezone"}}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(search_resp.status(), StatusCode::OK);
        assert_eq!(
            search_resp
                .headers()
                .get(MCP_SESSION_ID_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some(session_id.as_str())
        );
        let body = search_resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("cloudflare-docs__search_docs"));

        // 4. GET /mcp: 405 with Allow header for SSE Accept, 200 JSON otherwise
        let get_sse = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/mcp")
                    .header("accept", "text/event-stream")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_sse.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            get_sse
                .headers()
                .get(header::ALLOW)
                .and_then(|v| v.to_str().ok()),
            Some("POST, DELETE")
        );

        let get_info = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/mcp")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_info.status(), StatusCode::OK);
        let info_bytes = get_info.into_body().collect().await.unwrap().to_bytes();
        let info_json: serde_json::Value = serde_json::from_slice(&info_bytes).unwrap();
        assert_eq!(info_json["tools"].as_array().unwrap().len(), 6);

        // 4b. Origin CSRF protection: allow localhost, reject non-localhost Origin with 403
        let bad_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::ORIGIN, "https://evil.example")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        let local_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::ORIGIN, "http://localhost:3000")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":10,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(local_origin.status(), StatusCode::OK);

        // 5. DELETE /mcp -> 204 No Content
        let del_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/mcp")
                    .header(MCP_SESSION_ID_HEADER, session_id.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

        // 6. Legacy /internal/rpc is removed (404 Not Found)
        let old_rpc = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/internal/rpc")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(old_rpc.status(), StatusCode::NOT_FOUND);
    }
}
