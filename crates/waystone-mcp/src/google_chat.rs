//! Project-side REST fallback for Google Chat tools that the remote Google Chat
//! MCP server rejects for personal accounts (`send_message`, `search_messages`).
//!
//! The remote server is still used for every other Chat tool. These two tools
//! call the public Google Chat API with the same OAuth token that the gateway
//! already stores for the plugin.

use anyhow::{bail, Context, Result};
use chrono::{DateTime, FixedOffset};
use serde_json::{json, Value};

use crate::protocol::{McpCallToolResult, McpToolDef};
use crate::transport::http::HttpAuth;

pub const PLUGIN_ID: &str = "google-chat";
pub const DEFAULT_API_BASE: &str = "https://chat.googleapis.com";
pub const API_BASE_ENV: &str = "WAYSTONE_GOOGLE_CHAT_API_BASE";

pub fn handles_tool(name: &str) -> bool {
    matches!(name, "send_message" | "search_messages")
}

pub fn api_base() -> String {
    std::env::var(API_BASE_ENV)
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_API_BASE.to_string())
}

fn send_tool() -> McpToolDef {
    McpToolDef {
        name: "send_message".into(),
        description: Some(
            "Sends a Google Chat text message to a space (including external spaces) via the Google Chat REST API as the signed-in user."
                .into(),
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "conversationId": {
                    "type": "string",
                    "description": "Required. The conversation ID, format: `spaces/{space}`."
                },
                "messageText": {
                    "type": "string",
                    "description": "Required. The message text. Chat Markdown is supported."
                },
                "threadId": {
                    "type": "string",
                    "description": "Optional. Thread resource name, format: `spaces/{space}/threads/{thread}`."
                }
            },
            "required": ["conversationId", "messageText"]
        }),
        annotations: Some(json!({
            "readOnlyHint": false,
            "destructiveHint": false,
            "openWorldHint": false
        })),
    }
}

fn search_tool() -> McpToolDef {
    McpToolDef {
        name: "search_messages".into(),
        description: Some(
            "Searches Google Chat messages across accessible spaces via the Google Chat REST API as the signed-in user."
                .into(),
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "searchParameters": {
                    "type": "object",
                    "description": "Required. Filters for the search. An empty object searches recent messages.",
                    "properties": {
                        "conversationId": {
                            "type": "string",
                            "description": "Optional. Limit results to one conversation, format: `spaces/{space}`."
                        },
                        "endTime": {
                            "type": "string",
                            "description": "Optional. Only messages created before this ISO 8601 time."
                        },
                        "hasAttachment": {
                            "type": "boolean",
                            "description": "Optional. Only messages with an attachment."
                        },
                        "hasLink": {
                            "type": "boolean",
                            "description": "Optional. Only messages with a link."
                        },
                        "isUnread": {
                            "type": "boolean",
                            "description": "Optional. Only unread messages when true."
                        },
                        "keywords": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional. Keywords to match in message text."
                        },
                        "mentionsMe": {
                            "type": "boolean",
                            "description": "Optional. Only messages that mention the signed-in user."
                        },
                        "sender": {
                            "type": "string",
                            "description": "Optional. Sender email or `users/{id}` resource name."
                        },
                        "spaceDisplayNames": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional. Space display names to match."
                        },
                        "startTime": {
                            "type": "string",
                            "description": "Optional. Only messages created at or after this ISO 8601 time."
                        }
                    }
                },
                "pageSize": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 100,
                    "description": "Optional. Maximum results, from 1 to 100. Default 25."
                },
                "pageToken": {
                    "type": "string",
                    "description": "Optional. Page token from a previous search."
                }
            },
            "required": ["searchParameters"]
        }),
        annotations: Some(json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "openWorldHint": false
        })),
    }
}

pub fn local_tool_definitions() -> Vec<McpToolDef> {
    vec![send_tool(), search_tool()]
}

/// Replace the remote MCP definitions for the two fallback tools and keep every
/// other remote tool unchanged.
pub fn merge_remote_tools(tools: Vec<McpToolDef>) -> Vec<McpToolDef> {
    let local = local_tool_definitions();
    let mut merged = Vec::with_capacity(tools.len().max(local.len()));
    let mut used = vec![false; local.len()];
    for tool in tools {
        if let Some(idx) = local.iter().position(|l| l.name == tool.name) {
            merged.push(local[idx].clone());
            used[idx] = true;
        } else {
            merged.push(tool);
        }
    }
    for (idx, tool) in local.into_iter().enumerate() {
        if !used[idx] {
            merged.push(tool);
        }
    }
    merged
}

fn required_string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("Missing or empty `{key}`"))
}

fn valid_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw != "."
        && raw != ".."
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub(crate) fn normalize_space(raw: &str) -> Result<String> {
    let raw = raw.trim();
    let id = raw.strip_prefix("spaces/").unwrap_or(raw);
    if !valid_id(id) {
        bail!("Invalid conversationId `{raw}`: expected `spaces/{{space}}`");
    }
    Ok(format!("spaces/{id}"))
}

fn normalize_thread(raw: &str, space: &str) -> Result<String> {
    let raw = raw.trim();
    let prefix = format!("{space}/threads/");
    let id = raw.strip_prefix(&prefix).ok_or_else(|| {
        anyhow::anyhow!("Invalid threadId `{raw}`: expected `{prefix}{{thread}}`")
    })?;
    if !valid_id(id) {
        bail!("Invalid threadId `{raw}`: expected `{prefix}{{thread}}`");
    }
    Ok(format!("{prefix}{id}"))
}

fn reject_unsupported_arrays(args: &Value) -> Result<()> {
    for key in ["cards", "inlineCitations", "footerCitedSources"] {
        if let Some(value) = args.get(key) {
            let present = value
                .as_array()
                .map(|items| !items.is_empty())
                .unwrap_or(!value.is_null());
            if present {
                bail!(
                    "`{key}` is not supported by the Google Chat REST fallback; send text only"
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn build_send_request(base: &str, args: &Value) -> Result<(String, Value)> {
    let space = normalize_space(required_string(args, "conversationId")?)?;
    let text = required_string(args, "messageText")?;
    reject_unsupported_arrays(args)?;

    let mut body = json!({ "text": text });
    let mut url = format!("{}/v1/{space}/messages", base.trim_end_matches('/'));
    if let Some(raw_thread) = args
        .get("threadId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let thread = normalize_thread(raw_thread, &space)?;
        body["thread"] = json!({ "name": thread });
        url.push_str("?messageReplyOption=REPLY_MESSAGE_FALLBACK_TO_NEW_THREAD");
    }
    Ok((url, body))
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn push_string_list_filter(parts: &mut Vec<String>, field: &str, values: Option<&Vec<Value>>) {
    let Some(values) = values else { return };
    let items: Vec<String> = values
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| format!("{field}:{}", quote(v)))
        .collect();
    match items.len() {
        0 => {}
        1 => parts.push(items[0].clone()),
        _ => parts.push(format!("({})", items.join(" OR "))),
    }
}

fn format_keyword_term(term: &str) -> String {
    let is_simple = !term.is_empty()
        && term
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        && !matches!(term, "AND" | "OR" | "NOT");
    if is_simple {
        term.to_string()
    } else {
        quote(term)
    }
}

pub(crate) fn build_search_request(base: &str, args: &Value) -> Result<(String, Value)> {
    let params = args
        .get("searchParameters")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let map = params
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("`searchParameters` must be an object"))?;
    let mut parts: Vec<String> = Vec::new();

    if let Some(keywords) = map.get("keywords").and_then(Value::as_array) {
        let terms: Vec<String> = keywords
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(format_keyword_term)
            .collect();
        if !terms.is_empty() {
            parts.push(terms.join(" "));
        }
    }

    if let Some(raw) = map
        .get("conversationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let space = normalize_space(raw)?;
        parts.push(format!("space.name = {}", quote(&space)));
    }

    if let Some(types) = map.get("conversationTypes").and_then(Value::as_array) {
        if types.iter().any(|value| value.as_str().is_some()) {
            bail!(
                "`conversationTypes` is not supported by the Google Chat REST search filter; use `conversationId` or `spaceDisplayNames`"
            );
        }
    }

    push_string_list_filter(
        &mut parts,
        "space.display_name",
        map.get("spaceDisplayNames").and_then(Value::as_array),
    );

    if let Some(raw) = map
        .get("sender")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let name = if raw.starts_with("users/") {
            raw.to_string()
        } else {
            format!("users/{raw}")
        };
        parts.push(format!("sender.name = {}", quote(&name)));
    }

    let start_dt = if let Some(raw) = map
        .get("startTime")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let parsed = DateTime::parse_from_rfc3339(raw)
            .with_context(|| format!("Invalid `startTime` timestamp `{raw}`"))?;
        parts.push(format!("create_time >= {}", quote(raw)));
        Some(parsed)
    } else {
        None
    };
    if let Some(raw) = map
        .get("endTime")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let end_dt = DateTime::parse_from_rfc3339(raw)
            .with_context(|| format!("Invalid `endTime` timestamp `{raw}`"))?;
        if let Some(start) = start_dt {
            if start >= end_dt {
                bail!("`startTime` must be earlier than `endTime`");
            }
        }
    }
    if map.get("isUnread").and_then(Value::as_bool) == Some(true) {
        parts.push("is_unread()".into());
    }
    if map.get("hasLink").and_then(Value::as_bool) == Some(true) {
        parts.push("has_link()".into());
    }
    if map.get("hasAttachment").and_then(Value::as_bool) == Some(true) {
        parts.push("attachment:*".into());
    }
    if map.get("mentionsMe").and_then(Value::as_bool) == Some(true) {
        parts.push("annotations.user_mentions.user.name:\"users/me\"".into());
    }

    let filter = if parts.is_empty() {
        // The REST search method requires a filter. `*` returns recent messages
        // and keeps an empty `searchParameters` object useful.
        "*".to_string()
    } else {
        parts.join(" AND ")
    };

    let page_size = args
        .get("pageSize")
        .and_then(Value::as_u64)
        .map(|v| v.clamp(1, 100))
        .unwrap_or(25);
    let mut body = json!({ "filter": filter, "pageSize": page_size });
    if let Some(token) = args
        .get("pageToken")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        body["pageToken"] = json!(token);
    }

    Ok((
        format!(
            "{}/v1/spaces/-/messages:search",
            base.trim_end_matches('/')
        ),
        body,
    ))
}

fn truncate(value: &str, max: usize) -> &str {
    if value.len() <= max {
        return value;
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn message_result(body: Value) -> McpCallToolResult {
    let message = body.get("message").cloned().unwrap_or(body);
    let text = serde_json::to_string_pretty(&message).unwrap_or_else(|_| message.to_string());
    let mut out = McpCallToolResult::text(text);
    out.extra
        .insert("structuredContent".into(), json!({ "message": message }));
    out
}

fn search_end_time(args: &Value) -> Option<DateTime<FixedOffset>> {
    args.get("searchParameters")
        .and_then(|params| params.get("endTime"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
}

fn search_result(body: Value, end_time: Option<DateTime<FixedOffset>>) -> McpCallToolResult {
    let results = body
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let messages: Vec<Value> = results
        .iter()
        .filter_map(|result| result.get("message").cloned())
        .filter(|message| {
            let Some(end) = end_time else { return true };
            message
                .get("createTime")
                .and_then(Value::as_str)
                .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                .map(|created| created < end)
                .unwrap_or(false)
        })
        .collect();
    let next_page_token = body
        .get("nextPageToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| Value::String(v.to_string()))
        .unwrap_or(Value::Null);
    let payload = json!({
        "count": messages.len(),
        "messages": messages,
        "nextPageToken": next_page_token,
    });
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    let mut out = McpCallToolResult::text(text);
    out.extra.insert("structuredContent".into(), payload);
    out
}

/// Call the public Google Chat API for one of the two fallback tools.
pub async fn execute(
    client: &reqwest::Client,
    base: &str,
    auth: Option<&HttpAuth>,
    tool_name: &str,
    arguments: &Value,
) -> Result<McpCallToolResult> {
    let Some(HttpAuth::Bearer(token)) = auth else {
        bail!(
            "Google Chat plugin requires an OAuth access token. Open Waystone -> Plugins -> Google Chat and sign in again."
        );
    };
    if token.trim().is_empty() {
        bail!(
            "Google Chat OAuth token is empty. Open Waystone -> Plugins -> Google Chat and sign in again."
        );
    }

    let (url, body) = match tool_name {
        "send_message" => build_send_request(base, arguments)?,
        "search_messages" => build_search_request(base, arguments)?,
        _ => bail!("Google Chat REST fallback does not handle tool `{tool_name}`"),
    };

    let response = client
        .post(&url)
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("Google Chat API request failed: {url}"))?;
    let status = response.status().as_u16();
    let www_auth = response
        .headers()
        .get(reqwest::header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let text = read_chat_body_capped(response, 16 * 1024 * 1024).await?;

    if status == 401 {
        return Err(anyhow::Error::new(
            crate::protocol::TransportError::Unauthorized {
                www_authenticate: www_auth,
                message: format!("Google Chat API 401 Unauthorized: {}", truncate(&text, 2000)),
            },
        ));
    }
    if !(200..300).contains(&status) {
        return Ok(McpCallToolResult::error(format!(
            "Google Chat API error (HTTP {status}): {}",
            truncate(&text, 2000)
        )));
    }

    let parsed: Value = serde_json::from_str(&text)
        .unwrap_or_else(|_| json!({ "raw": truncate(&text, 4000) }));
    Ok(if tool_name == "send_message" {
        message_result(parsed)
    } else {
        search_result(parsed, search_end_time(arguments))
    })
}

async fn read_chat_body_capped(mut resp: reqwest::Response, max_bytes: usize) -> Result<String> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .context("Failed to read Google Chat API response body")?
    {
        if buf.len() + chunk.len() > max_bytes {
            bail!("Google Chat API response exceeded {max_bytes} byte limit");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
pub(crate) type MockCalls = std::sync::Arc<std::sync::Mutex<Vec<(String, Value, String)>>>;

#[cfg(test)]
pub(crate) async fn spawn_mock_server() -> (String, MockCalls) {
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode, Uri},
        response::{IntoResponse, Response},
        routing::post,
        Json, Router,
    };

    async fn handler(
        State(calls): State<MockCalls>,
        headers: HeaderMap,
        uri: Uri,
        Json(body): Json<Value>,
    ) -> Response {
        let path = uri.path().to_string();
        let auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        calls
            .lock()
            .unwrap()
            .push((path.clone(), body.clone(), auth));
        if path.ends_with(":search") {
            (
                StatusCode::OK,
                Json(json!({
                    "results": [
                        { "message": {
                            "name": "spaces/AAQ/messages/1",
                            "text": "hello from search",
                            "sender": { "email": "demo@example.com" }
                        } }
                    ],
                    "nextPageToken": ""
                })),
            )
                .into_response()
        } else {
            (
                StatusCode::OK,
                Json(json!({
                    "name": "spaces/AAQ/messages/2",
                    "text": body.get("text").cloned().unwrap_or(Value::Null),
                    "sender": { "email": "demo@example.com" }
                })),
            )
                .into_response()
        }
    }

    let calls: MockCalls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/spaces/{space}/messages", post(handler))
        .route("/v1/spaces/-/messages:search", post(handler))
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), calls)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_request_maps_space_text_and_thread() {
        let (url, body) = build_send_request(
            "https://chat.googleapis.com/",
            &json!({
                "conversationId": "spaces/AAQAFbu2zrs",
                "messageText": "hello",
                "threadId": "spaces/AAQAFbu2zrs/threads/abc"
            }),
        )
        .unwrap();
        assert_eq!(
            url,
            "https://chat.googleapis.com/v1/spaces/AAQAFbu2zrs/messages?messageReplyOption=REPLY_MESSAGE_FALLBACK_TO_NEW_THREAD"
        );
        assert_eq!(body["text"], "hello");
        assert_eq!(body["thread"]["name"], "spaces/AAQAFbu2zrs/threads/abc");
    }

    #[test]
    fn send_request_rejects_cards_and_bad_space_ids() {
        assert!(build_send_request(
            "https://chat.googleapis.com",
            &json!({
                "conversationId": "spaces/AAQ",
                "messageText": "hello",
                "cards": [{ "name": "card" }]
            })
        )
        .is_err());
        assert!(build_send_request(
            "https://chat.googleapis.com",
            &json!({ "conversationId": "spaces/AAQ/threads/x", "messageText": "hello" })
        )
        .is_err());
    }

    #[test]
    fn search_request_builds_filter_from_parameters() {
        let (url, body) = build_search_request(
            "https://chat.googleapis.com",
            &json!({
                "searchParameters": {
                    "keywords": ["waystone", "demo"],
                    "conversationId": "spaces/AAQAFbu2zrs",
                    "sender": "wkdasda29@gmail.com",
                    "isUnread": true
                },
                "pageSize": 500
            }),
        )
        .unwrap();
        assert_eq!(url, "https://chat.googleapis.com/v1/spaces/-/messages:search");
        let filter = body["filter"].as_str().unwrap();
        assert!(filter.contains("waystone demo"));
        assert!(filter.contains("space.name = \"spaces/AAQAFbu2zrs\""));
        assert!(filter.contains("sender.name = \"users/wkdasda29@gmail.com\""));
        assert!(filter.contains("is_unread()"));
        assert_eq!(body["pageSize"], 100);
    }

    #[test]
    fn empty_search_uses_a_valid_broad_filter() {
        let (_, body) = build_search_request(
            "https://chat.googleapis.com",
            &json!({ "searchParameters": {} }),
        )
        .unwrap();
        assert_eq!(body["filter"], "*");
        assert_eq!(body["pageSize"], 25);
    }

    #[test]
    fn search_end_time_filters_messages_after_the_api_call() {
        let body = json!({
            "results": [
                { "message": { "name": "m1", "createTime": "2026-12-10T09:00:00Z" } },
                { "message": { "name": "m2", "createTime": "2026-12-10T11:00:00Z" } }
            ]
        });
        let end = DateTime::parse_from_rfc3339("2026-12-10T10:00:00Z").unwrap();
        let out = search_result(body, Some(end));
        let text = out.content[0].text.as_deref().unwrap();
        assert!(text.contains("m1"));
        assert!(!text.contains("m2"));
    }

    #[test]
    fn search_rejects_conversation_types_and_invalid_end_time() {
        assert!(build_search_request(
            "https://chat.googleapis.com",
            &json!({ "searchParameters": { "conversationTypes": ["SPACE"] } })
        )
        .is_err());
        assert!(build_search_request(
            "https://chat.googleapis.com",
            &json!({ "searchParameters": { "startTime": "not-a-time" } })
        )
        .is_err());
        assert!(build_search_request(
            "https://chat.googleapis.com",
            &json!({ "searchParameters": { "endTime": "not-a-time" } })
        )
        .is_err());
        assert!(build_search_request(
            "https://chat.googleapis.com",
            &json!({
                "searchParameters": {
                    "startTime": "2026-12-10T12:00:00Z",
                    "endTime": "2026-12-10T10:00:00Z"
                }
            })
        )
        .is_err());
    }

    #[test]
    fn search_quotes_special_keywords_and_normalizes_empty_page_token() {
        let (_, body) = build_search_request(
            "https://chat.googleapis.com",
            &json!({
                "searchParameters": {
                    "keywords": ["waystone", "hello world", "a:b\"c", "AND"]
                }
            }),
        )
        .unwrap();
        let filter = body["filter"].as_str().unwrap();
        assert_eq!(filter, "waystone \"hello world\" \"a:b\\\"c\" \"AND\"");

        let out = search_result(
            json!({
                "results": [],
                "nextPageToken": ""
            }),
            None,
        );
        assert_eq!(out.extra["structuredContent"]["nextPageToken"], Value::Null);
    }

    #[test]
    fn merge_replaces_only_the_two_fallback_tools() {
        let remote = vec![
            McpToolDef {
                name: "send_message".into(),
                description: Some("old send".into()),
                input_schema: json!({ "type": "object" }),
                annotations: None,
            },
            McpToolDef {
                name: "list_messages".into(),
                description: Some("keep me".into()),
                input_schema: json!({ "type": "object" }),
                annotations: None,
            },
        ];
        let merged = merge_remote_tools(remote);
        assert_eq!(merged.len(), 3);
        assert_eq!(
            merged
                .iter()
                .find(|t| t.name == "send_message")
                .and_then(|t| t.description.as_deref()),
            send_tool().description.as_deref()
        );
        assert!(merged.iter().any(|t| t.name == "list_messages"));
        assert!(merged.iter().any(|t| t.name == "search_messages"));
    }

    #[tokio::test]
    async fn execute_posts_send_and_search_to_rest_api() {
        let (base, calls) = spawn_mock_server().await;
        let client = reqwest::Client::new();
        let auth = HttpAuth::Bearer("test-token".into());

        let sent = execute(
            &client,
            &base,
            Some(&auth),
            "send_message",
            &json!({
                "conversationId": "spaces/AAQAFbu2zrs",
                "messageText": "hello from the fallback"
            }),
        )
        .await
        .unwrap();
        assert!(!sent.is_error);
        assert!(sent.content[0]
            .text
            .as_deref()
            .unwrap_or("")
            .contains("spaces/AAQ/messages/2"));

        let found = execute(
            &client,
            &base,
            Some(&auth),
            "search_messages",
            &json!({ "searchParameters": { "keywords": ["hello"] } }),
        )
        .await
        .unwrap();
        assert!(!found.is_error);
        assert!(found.content[0]
            .text
            .as_deref()
            .unwrap_or("")
            .contains("hello from search"));

        let recorded = calls.lock().unwrap();
        assert!(recorded.iter().any(|(path, body, auth)| {
            path == "/v1/spaces/AAQAFbu2zrs/messages"
                && body["text"] == "hello from the fallback"
                && auth == "Bearer test-token"
        }));
        assert!(recorded
            .iter()
            .any(|(path, _, _)| path == "/v1/spaces/-/messages:search"));
    }

    #[tokio::test]
    async fn execute_returns_google_errors_without_masking_them() {
        use axum::{http::StatusCode, routing::post, Router};
        let app = Router::new().route(
            "/v1/spaces/{space}/messages",
            post(|| async { (StatusCode::FORBIDDEN, "denied by Google") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let out = execute(
            &reqwest::Client::new(),
            &format!("http://{addr}"),
            Some(&HttpAuth::Bearer("token".into())),
            "send_message",
            &json!({ "conversationId": "spaces/AAQ", "messageText": "hello" }),
        )
        .await
        .unwrap();
        assert!(out.is_error);
        assert!(out.content[0]
            .text
            .as_deref()
            .unwrap_or("")
            .contains("HTTP 403"));
        assert!(out.content[0]
            .text
            .as_deref()
            .unwrap_or("")
            .contains("denied by Google"));
    }

    #[tokio::test]
    async fn execute_surfaces_401_for_the_gateway_refresh_path() {
        use axum::{http::StatusCode, routing::post, Router};
        let app = Router::new().route(
            "/v1/spaces/{space}/messages",
            post(|| async { (StatusCode::UNAUTHORIZED, "expired") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let err = execute(
            &reqwest::Client::new(),
            &format!("http://{addr}"),
            Some(&HttpAuth::Bearer("token".into())),
            "send_message",
            &json!({ "conversationId": "spaces/AAQ", "messageText": "hello" }),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("401 Unauthorized"));
        assert!(err
            .downcast_ref::<crate::protocol::TransportError>()
            .is_some_and(crate::protocol::TransportError::is_unauthorized));
    }

    #[test]
    fn valid_id_rejects_dot_path_segments() {
        assert!(!valid_id("."));
        assert!(!valid_id(".."));
        assert!(normalize_space("spaces/.").is_err());
        assert!(normalize_space("spaces/..").is_err());
        assert!(normalize_thread("spaces/AAQ/threads/..", "spaces/AAQ").is_err());
        assert!(normalize_thread("spaces/AAQ/threads/.", "spaces/AAQ").is_err());
        assert!(valid_id("AAQ.123_abc-def"));
    }
}
