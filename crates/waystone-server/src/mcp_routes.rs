use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use waystone_mcp::protocol::JsonRpcRequest;

use crate::AppState;

/// Internal loopback JSON-RPC endpoint used exclusively by the local `waystone.exe stdio` bridge.
pub fn router() -> Router<AppState> {
    Router::new().route("/internal/rpc", post(internal_rpc_handler))
}

async fn internal_rpc_handler(
    State(state): State<AppState>,
    Json(payload): Json<Value>,
) -> Response {
    if let Some(arr) = payload.as_array() {
        let mut responses = Vec::new();
        for item in arr {
            if let Ok(req) = serde_json::from_value::<JsonRpcRequest>(item.clone()) {
                if let Some(resp) = state.gateway.handle_rpc(req).await {
                    responses.push(resp);
                }
            }
        }
        return if responses.is_empty() {
            StatusCode::ACCEPTED.into_response()
        } else {
            (StatusCode::OK, Json(responses)).into_response()
        };
    }

    match serde_json::from_value::<JsonRpcRequest>(payload) {
        Ok(req) => match state.gateway.handle_rpc(req).await {
            Some(resp) => (StatusCode::OK, Json(resp)).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        },
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": format!("Parse error: {err}") }
            })),
        )
            .into_response(),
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
    use waystone_core::{AppConfig, Database, SecretVault};
    use waystone_mcp::McpGateway;

    use crate::build_router;

    #[tokio::test]
    async fn internal_rpc_serves_mcp_and_no_http_mcp_endpoint_is_exposed() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault).unwrap();
        let (tx, _) = broadcast::channel(8);
        let (show_tx, _) = broadcast::channel(8);
        let app = build_router(AppState {
            gateway: Arc::clone(&gw),
            oauth_events: tx,
            show_events: show_tx,
        });

        // 1. initialize -> 200 OK + protocolVersion 2025-03-26
        let init_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/internal/rpc")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(init_resp.status(), StatusCode::OK);
        let init_body = init_resp.into_body().collect().await.unwrap().to_bytes();
        let init_json: serde_json::Value = serde_json::from_slice(&init_body).unwrap();
        assert_eq!(init_json["result"]["protocolVersion"], "2025-03-26");

        // 2. notifications/initialized -> 202 Accepted
        let notif_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/internal/rpc")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(notif_resp.status(), StatusCode::ACCEPTED);

        // 3. tools/call search_tools -> finds time__get_current_time
        let search_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/internal/rpc")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_tools","arguments":{"query":"timezone"}}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(search_resp.status(), StatusCode::OK);
        let body = search_resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(v["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("time__get_current_time"));

        // 4. Public /mcp endpoint is NOT exposed (404)
        let mcp_post = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_post.status(), StatusCode::NOT_FOUND);

        let mcp_get = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/mcp")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_get.status(), StatusCode::NOT_FOUND);
    }
}
