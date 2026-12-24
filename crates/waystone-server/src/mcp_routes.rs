use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    RwLock,
};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;
use waystone_mcp::protocol::JsonRpcRequest;

use crate::AppState;

const MCP_SESSION_ID_HEADER: &str = "mcp-session-id";
const LIST_CHANGED_METHODS: [&str; 3] = [
    "notifications/tools/list_changed",
    "notifications/prompts/list_changed",
    "notifications/resources/list_changed",
];

pub struct SessionRegistry {
    sessions: RwLock<HashMap<String, Instant>>,
    terminated: RwLock<HashMap<String, Instant>>,
    next_event_id: AtomicU64,
    recent_events: RwLock<VecDeque<(u64, String)>>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            terminated: RwLock::new(HashMap::new()),
            next_event_id: AtomicU64::new(1),
            recent_events: RwLock::new(VecDeque::with_capacity(64)),
        }
    }

    pub fn touch(&self, session_id: &str) {
        if let Ok(mut guard) = self.sessions.write() {
            let now = Instant::now();
            guard.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(3600));
            guard.insert(session_id.to_string(), now);
        }
    }

    pub fn terminate(&self, session_id: &str) {
        if let Ok(mut guard) = self.sessions.write() {
            guard.remove(session_id);
        }
        if let Ok(mut tguard) = self.terminated.write() {
            let now = Instant::now();
            tguard.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(3600));
            tguard.insert(session_id.to_string(), now);
        }
    }

    pub fn is_terminated(&self, session_id: &str) -> bool {
        self.terminated
            .read()
            .ok()
            .is_some_and(|g| g.contains_key(session_id))
    }

    pub fn remove(&self, session_id: &str) {
        self.terminate(session_id);
    }

    pub fn record_event(&self, payload: String) -> u64 {
        let id = self.next_event_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.recent_events.write() {
            while guard.len() >= 64 {
                guard.pop_front();
            }
            guard.push_back((id, payload));
        }
        id
    }

    pub fn replay_after(&self, last_id: u64) -> Vec<(u64, String)> {
        self.recent_events
            .read()
            .ok()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|(id, _)| *id > last_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Default for SessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// MCP Streamable HTTP (`2025-03-26`) endpoint exposed at `/mcp`.
pub fn router() -> Router<AppState> {
    Router::new().route(
        "/mcp",
        post(mcp_post_handler)
            .get(mcp_get_handler)
            .delete(mcp_delete_handler),
    )
}

pub(crate) fn is_allowed_origin(headers: &HeaderMap) -> bool {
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
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    matches!(
        parsed.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("[::1]")
    )
}

fn extract_session_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get(MCP_SESSION_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

async fn mcp_get_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }

    let wants_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase().contains("text/event-stream"))
        .unwrap_or(false);

    if wants_sse {
        let incoming_session = extract_session_id(&headers);
        if let Some(ref sid) = incoming_session {
            if state.sessions.is_terminated(sid) {
                return (StatusCode::NOT_FOUND, "Session terminated").into_response();
            }
            state.sessions.touch(sid);
        }
        let mut pending: VecDeque<Event> = VecDeque::new();
        if let Some(last_id) = headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
        {
            for (eid, payload) in state.sessions.replay_after(last_id) {
                pending.push_back(
                    Event::default()
                        .id(eid.to_string())
                        .event("message")
                        .data(payload),
                );
            }
        }
        let rx = state.gateway.subscribe_plugins_changed();
        let sessions = state.sessions.clone();
        let stream = futures_util::stream::unfold(
            (rx, pending, sessions),
            |(mut rx, mut pending, sessions)| async move {
                if let Some(ev) = pending.pop_front() {
                    return Some((Ok::<Event, Infallible>(ev), (rx, pending, sessions)));
                }
                loop {
                    match rx.recv().await {
                        Ok(()) | Err(RecvError::Lagged(_)) => {
                            for method in LIST_CHANGED_METHODS {
                                let payload =
                                    json!({ "jsonrpc": "2.0", "method": method }).to_string();
                                let eid = sessions.record_event(payload.clone());
                                pending.push_back(
                                    Event::default()
                                        .id(eid.to_string())
                                        .event("message")
                                        .data(payload),
                                );
                            }
                            if let Some(ev) = pending.pop_front() {
                                return Some((
                                    Ok::<Event, Infallible>(ev),
                                    (rx, pending, sessions),
                                ));
                            }
                        }
                        Err(RecvError::Closed) => return None,
                    }
                }
            },
        );

        let resp = Sse::new(stream)
            .keep_alive(
                KeepAlive::new()
                    .interval(Duration::from_secs(20))
                    .text("keepalive"),
            )
            .into_response();
        return with_session_header(resp, incoming_session.as_deref());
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
            "mode": "stateless-compatible",
            "version": "2025-03-26",
            "tools": tools
        })),
    )
        .into_response()
}

async fn mcp_delete_handler(State(state): State<AppState>, headers: HeaderMap) -> StatusCode {
    if !is_allowed_origin(&headers) {
        return StatusCode::FORBIDDEN;
    }
    if let Some(sid) = extract_session_id(&headers) {
        state.sessions.terminate(&sid);
        state.gateway.scratchpad().clear_session(&sid);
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

fn is_json_content_type(headers: &HeaderMap) -> bool {
    let Some(ct) = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let media = ct.split(';').next().unwrap_or("").trim();
    media.eq_ignore_ascii_case("application/json")
}

async fn mcp_post_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }
    if !is_json_content_type(&headers) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected Content-Type: application/json",
        )
            .into_response();
    }
    let incoming_session = extract_session_id(&headers);
    if let Some(ref sid) = incoming_session {
        if state.sessions.is_terminated(sid) {
            return (StatusCode::NOT_FOUND, "Session terminated").into_response();
        }
    }
    let wants_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase().contains("text/event-stream"))
        .unwrap_or(false);

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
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
            return with_session_header(resp, incoming_session.as_deref());
        }
    };

    if let Some(arr) = payload.as_array() {
        if arr.is_empty() {
            let resp = (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32600, "message": "Invalid Request: empty batch" }
                })),
            )
                .into_response();
            return with_session_header(resp, incoming_session.as_deref());
        }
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
        if let Some(ref sid) = session_id {
            state.sessions.touch(sid);
        }
        let eff_session = session_id.as_deref().unwrap_or("default");

        let futs = arr.iter().map(|item| {
            let gw = state.gateway.clone();
            let item = item.clone();
            async move {
                match serde_json::from_value::<JsonRpcRequest>(item.clone()) {
                    Ok(req) => gw.handle_rpc_in_session(eff_session, req).await,
                    Err(err) => {
                        let req_id = item.get("id").cloned();
                        Some(waystone_mcp::protocol::JsonRpcResponse::err(
                            req_id,
                            -32600,
                            format!("Invalid Request: {err}"),
                        ))
                    }
                }
            }
        });
        let responses: Vec<_> = futures_util::future::join_all(futs)
            .await
            .into_iter()
            .flatten()
            .collect();
        let resp = if responses.is_empty() {
            StatusCode::ACCEPTED.into_response()
        } else if wants_sse {
            let data = serde_json::to_string(&responses).unwrap_or_default();
            let stream = futures_util::stream::once(async move {
                Ok::<Event, Infallible>(Event::default().event("message").data(data))
            });
            Sse::new(stream).into_response()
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
            if let Some(ref sid) = session_id {
                state.sessions.touch(sid);
            }
            let eff_session = session_id.as_deref().unwrap_or("default");
            let resp = match state.gateway.handle_rpc_in_session(eff_session, req).await {
                Some(resp) if wants_sse => {
                    let data = serde_json::to_string(&resp).unwrap_or_default();
                    let stream = futures_util::stream::once(async move {
                        Ok::<Event, Infallible>(Event::default().event("message").data(data))
                    });
                    Sse::new(stream).into_response()
                }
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
                    "error": { "code": -32600, "message": format!("Invalid Request: {err}") }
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
                annotations: None,
                updated_at: "2026-12-03T00:00:00Z".into(),
            }],
        )
        .unwrap();
        let (tx, _) = broadcast::channel(8);
        let (show_tx, _) = broadcast::channel(8);
        let app = build_router(AppState::new(Arc::clone(&gw), tx, show_tx));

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

        // 4. GET /mcp: 200 text/event-stream for SSE Accept delivering list_changed events, 200 JSON otherwise
        let get_sse = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/mcp")
                    .header("accept", "text/event-stream")
                    .header(MCP_SESSION_ID_HEADER, session_id.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_sse.status(), StatusCode::OK);
        assert!(get_sse
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("text/event-stream"));
        assert_eq!(
            get_sse
                .headers()
                .get(MCP_SESSION_ID_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some(session_id.as_str())
        );

        gw.notify_plugins_changed();
        let mut sse_body = get_sse.into_body();
        let mut collected = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !collected.contains("notifications/resources/list_changed") {
                if let Some(Ok(frame)) = sse_body.frame().await {
                    if let Some(data) = frame.data_ref() {
                        collected.push_str(&String::from_utf8_lossy(data));
                    }
                } else {
                    break;
                }
            }
        })
        .await
        .expect("timed out waiting for SSE list_changed events");
        assert!(collected.contains("notifications/tools/list_changed"));
        assert!(collected.contains("notifications/prompts/list_changed"));
        assert!(collected.contains("notifications/resources/list_changed"));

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
        assert_eq!(info_json["tools"].as_array().unwrap().len(), 2);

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

        // 5. DELETE /mcp -> 204 No Content, clears session scratchpad, and rejects session reuse with 404
        gw.scratchpad()
            .store_for_session(&session_id, "t", "session-secret-payload".into(), None);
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

        let reused_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(MCP_SESSION_ID_HEADER, session_id.as_str())
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":11,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reused_resp.status(), StatusCode::NOT_FOUND);

        // Stateless POST without Mcp-Session-Id still succeeds (L5)
        let stateless_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":12,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stateless_resp.status(), StatusCode::OK);

        // 6. Legacy /internal/rpc is removed (404 Not Found)
        let old_rpc = app
            .clone()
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

        // 7. Malformed JSON returns JSON-RPC -32700 with application/json (F-04)
        let bad_json = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(Body::from("{not json"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_json.status(), StatusCode::BAD_REQUEST);
        assert!(bad_json
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("application/json"));
        let bad_json_bytes = bad_json.into_body().collect().await.unwrap().to_bytes();
        let bad_json_val: serde_json::Value = serde_json::from_slice(&bad_json_bytes).unwrap();
        assert_eq!(bad_json_val["jsonrpc"], "2.0");
        assert!(bad_json_val["id"].is_null());
        assert_eq!(bad_json_val["error"]["code"], -32700);

        // 8. Non-JSON Content-Type -> 415 Unsupported Media Type; non-HTTP Origin -> 403
        let bad_ct = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "text/plain")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_ct.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        let ftp_origin = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::ORIGIN, "ftp://localhost")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ftp_origin.status(), StatusCode::FORBIDDEN);
    }
}
