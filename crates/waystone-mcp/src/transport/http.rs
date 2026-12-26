use anyhow::{Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;
use waystone_core::WAYSTONE_RELEASE_VERSION;

use crate::protocol::{
    JsonRpcRequest, JsonRpcResponse, McpCallToolResult, McpToolDef, TransportError,
};

const MCP_PROTOCOL_V2026: &str = "2026-07-28";
const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_LIST_TOOLS_PAGES: usize = 20;
const MAX_REDIRECT_HOPS: usize = 5;
const SESSION_TTL: Duration = Duration::from_secs(3600);
const MAX_SESSIONS: usize = 64;

fn is_loopback_url(url: &url::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let unbracketed = host.trim_matches(['[', ']']);
    let norm = unbracketed.trim_end_matches('.').to_ascii_lowercase();
    let parsed_ip = unbracketed.parse::<std::net::IpAddr>().ok();
    norm == "localhost"
        || norm.ends_with(".localhost")
        || parsed_ip.is_some_and(|ip| ip.is_loopback())
}

fn is_same_origin(a: &url::Url, b: &url::Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .map(|h| h.to_ascii_lowercase())
            == b.host_str().map(|h| h.to_ascii_lowercase())
        && a.port_or_known_default() == b.port_or_known_default()
}

fn validate_redirect_target(
    initial: Option<&url::Url>,
    next: &url::Url,
    allow_private: bool,
) -> std::result::Result<(), String> {
    if !matches!(next.scheme(), "http" | "https") {
        return Err(format!("Redirect to disallowed scheme `{}`", next.scheme()));
    }
    let Some(host) = next.host_str() else {
        return Err("Redirect URL missing host".into());
    };
    let initial_is_loopback = initial.is_some_and(is_loopback_url);
    let next_is_loopback = is_loopback_url(next);
    if !allow_private {
        if next.scheme() == "http" && !(next_is_loopback && initial_is_loopback) {
            return Err(format!(
                "Refusing insecure HTTP redirect to `{}`",
                next.as_str()
            ));
        }
        if next_is_loopback && !initial_is_loopback {
            return Err(format!(
                "Refusing redirect from public URL to loopback host `{host}`"
            ));
        }
        if !next_is_loopback {
            let unbracketed = host.trim_matches(['[', ']']);
            let norm = unbracketed.trim_end_matches('.').to_ascii_lowercase();
            if norm == "local"
                || norm.ends_with(".local")
                || norm == "internal"
                || norm.ends_with(".internal")
            {
                return Err(format!("Refusing redirect to local/internal host `{host}`"));
            }
            if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>() {
                if crate::gateway::safety::is_disallowed_remote_ip(ip) {
                    return Err(format!(
                        "Refusing redirect to disallowed private/metadata IP `{ip}`"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn build_http_client(allow_private: bool) -> reqwest::Client {
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECT_HOPS {
            return attempt.error("Too many redirects");
        }
        let initial = attempt.previous().first();
        if let Err(reason) = validate_redirect_target(initial, attempt.url(), allow_private) {
            return attempt.error(reason);
        }
        // Never allow reqwest to auto-follow cross-origin redirects so custom auth headers
        // (e.g. X-Api-Key / X-Goog-Api-Key) are never leaked to another origin.
        if initial.is_some_and(|orig| !is_same_origin(orig, attempt.url())) {
            return attempt.stop();
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .redirect(policy)
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(60))
        .timeout(Duration::from_secs(45))
        .user_agent(format!("Waystone/{WAYSTONE_RELEASE_VERSION}"))
        .build()
        .unwrap_or_default()
}

/// One selectable option from an MCP form elicitation challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElicitationOption {
    pub value: String,
    pub label: String,
}

/// Server-driven MCP form elicitation challenge returned via `resultType: "input_required"`.
#[derive(Debug, Clone)]
pub struct ElicitationChallenge {
    pub request_key: String,
    pub field_name: String,
    pub options: Vec<ElicitationOption>,
    pub request_state: String,
}

/// Returns `true` when `url` targets a Google Workspace stateless `/mcp/v1` (or People) endpoint.
pub fn is_google_workspace_mcp_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_lc = host.to_ascii_lowercase();
    host_lc.ends_with("mcp.googleapis.com") || host_lc == "people.googleapis.com"
}

fn google_workspace_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MCP_PROTOCOL_V2026,
        "io.modelcontextprotocol/clientInfo": {
            "name": "Waystone",
            "version": WAYSTONE_RELEASE_VERSION
        },
        "io.modelcontextprotocol/clientCapabilities": {
            "elicitation": { "form": {} }
        }
    })
}

fn encode_header_value(v: &str) -> String {
    if v.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        v.to_string()
    } else {
        use base64::Engine;
        format!(
            "=?base64?{}?=",
            base64::engine::general_purpose::STANDARD.encode(v.as_bytes())
        )
    }
}

/// SEP-2243 routing headers (`Mcp-Method`, `Mcp-Name`) mirrored from the JSON-RPC body.
fn mcp_routing_headers(method: &str, params: Option<&Value>) -> Vec<(&'static str, String)> {
    let mut out = vec![("Mcp-Method", encode_header_value(method))];
    let name = match method {
        "tools/call" | "prompts/get" => params.and_then(|p| p.get("name")).and_then(|v| v.as_str()),
        "resources/read" | "resources/subscribe" | "resources/unsubscribe" => {
            params.and_then(|p| p.get("uri")).and_then(|v| v.as_str())
        }
        _ => None,
    };
    if let Some(n) = name {
        out.push(("Mcp-Name", encode_header_value(n)));
    }
    out
}

/// Parses a stateless `2026-07-28` `input_required` result containing an `elicitation/create` form prompt.
pub fn parse_elicitation_challenge(result: &Value) -> Option<ElicitationChallenge> {
    if result.get("resultType").and_then(|v| v.as_str()) != Some("input_required") {
        return None;
    }
    let request_state = result
        .get("requestState")
        .and_then(|v| v.as_str())?
        .to_string();
    let input_requests = result.get("inputRequests").and_then(|v| v.as_object())?;

    let (request_key, req_obj) = input_requests
        .get("approval_choice")
        .map(|v| ("approval_choice".to_string(), v))
        .or_else(|| {
            input_requests
                .iter()
                .find(|(_, v)| {
                    v.get("method").and_then(|m| m.as_str()) == Some("elicitation/create")
                        && v.get("params")
                            .and_then(|p| p.get("mode"))
                            .and_then(|m| m.as_str())
                            == Some("form")
                })
                .map(|(k, v)| (k.clone(), v))
        })?;

    if req_obj.get("method").and_then(|m| m.as_str()) != Some("elicitation/create") {
        return None;
    }
    let params = req_obj.get("params")?;
    if params.get("mode").and_then(|m| m.as_str()) != Some("form") {
        return None;
    }

    let props = params
        .get("requestedSchema")
        .and_then(|s| s.get("properties"))
        .and_then(|p| p.as_object());

    let (field_name, prop_val) = props
        .and_then(|p| {
            p.get("approval_choice")
                .map(|v| ("approval_choice".to_string(), Some(v)))
                .or_else(|| p.iter().next().map(|(k, v)| (k.clone(), Some(v))))
        })
        .unwrap_or_else(|| (request_key.clone(), None));

    let mut options = Vec::new();
    if let Some(prop) = prop_val {
        if let Some(enum_vals) = prop.get("enum").and_then(|v| v.as_array()) {
            let enum_names = prop.get("enumNames").and_then(|v| v.as_array());
            for (idx, val) in enum_vals.iter().enumerate() {
                if let Some(raw) = val.as_str() {
                    let label = enum_names
                        .and_then(|names| names.get(idx))
                        .and_then(|v| v.as_str())
                        .unwrap_or(raw)
                        .to_string();
                    options.push(ElicitationOption {
                        value: raw.to_string(),
                        label,
                    });
                }
            }
        } else if let Some(one_of) = prop.get("oneOf").and_then(|v| v.as_array()) {
            for entry in one_of {
                if let Some(raw) = entry.get("const").and_then(|v| v.as_str()) {
                    let label = entry
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or(raw)
                        .to_string();
                    options.push(ElicitationOption {
                        value: raw.to_string(),
                        label,
                    });
                }
            }
        }
    }

    if options.is_empty() {
        options.push(ElicitationOption {
            value: "ALLOW_ONCE".into(),
            label: "Allow once".into(),
        });
        options.push(ElicitationOption {
            value: "DENY_ONCE".into(),
            label: "Don't allow".into(),
        });
    }

    Some(ElicitationChallenge {
        request_key,
        field_name,
        options,
        request_state,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElicitationPolicy {
    Deny,
    AllowOnce,
    AllowAlways,
}

fn pick_elicitation_option(options: &[ElicitationOption], prefer_always: bool) -> String {
    if prefer_always {
        if let Some(opt) = options.iter().find(|o| {
            let up = o.value.to_ascii_uppercase();
            up.contains("ALWAYS") && !up.starts_with("DENY")
        }) {
            return opt.value.clone();
        }
    }
    if let Some(opt) = options
        .iter()
        .find(|o| o.value.to_ascii_uppercase().starts_with("ALLOW"))
    {
        return opt.value.clone();
    }
    if let Some(opt) = options
        .iter()
        .find(|o| !o.value.to_ascii_uppercase().starts_with("DENY"))
    {
        return opt.value.clone();
    }
    "ALLOW_ONCE".to_string()
}

/// Outbound HTTP authentication credential for a remote MCP server.
#[derive(Clone)]
pub enum HttpAuth {
    Bearer(String),
    Header { name: String, value: String },
}

impl std::fmt::Debug for HttpAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bearer(_) => f.debug_tuple("Bearer").field(&"[REDACTED]").finish(),
            Self::Header { name, .. } => f
                .debug_struct("Header")
                .field("name", name)
                .field("value", &"[REDACTED]")
                .finish(),
        }
    }
}

struct CachedSession {
    session_id: String,
    last_used: Instant,
}

struct CircuitState {
    consecutive_failures: u32,
    open_until: Option<Instant>,
}

/// Streamable HTTP / SSE MCP client supporting optional Bearer/header authentication, session reuse,
/// per-endpoint init locks, bounded retries, circuit breaker, and `2026-07-28` form elicitation.
pub struct HttpMcpClient {
    http: reqwest::Client,
    http_allow_private: reqwest::Client,
    next_id: AtomicU64,
    sessions: AsyncMutex<HashMap<String, CachedSession>>,
    init_locks: AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    circuits: AsyncMutex<HashMap<String, CircuitState>>,
}

impl Default for HttpMcpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpMcpClient {
    pub fn new() -> Self {
        Self {
            http: build_http_client(false),
            http_allow_private: build_http_client(true),
            next_id: AtomicU64::new(1),
            sessions: AsyncMutex::new(HashMap::new()),
            init_locks: AsyncMutex::new(HashMap::new()),
            circuits: AsyncMutex::new(HashMap::new()),
        }
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    fn client_for(&self, allow_private: bool) -> &reqwest::Client {
        if allow_private {
            &self.http_allow_private
        } else {
            &self.http
        }
    }

    /// Sends a request built by `make_req(client, target_url, include_auth)` and follows any
    /// cross-origin 3xx redirects stopped by our custom `Policy` WITHOUT forwarding auth headers,
    /// while validating every redirect hop against SSRF rules.
    async fn send_with_safe_redirects<F>(
        &self,
        initial_url: &str,
        allow_private: bool,
        make_req: F,
    ) -> std::result::Result<reqwest::Response, reqwest::Error>
    where
        F: Fn(&reqwest::Client, &str, bool) -> reqwest::RequestBuilder,
    {
        let client = self.client_for(allow_private);
        let initial_parsed = url::Url::parse(initial_url).ok();
        let mut current_url = initial_url.to_string();
        let mut include_auth = true;

        for hop in 0..=MAX_REDIRECT_HOPS {
            let resp = make_req(client, &current_url, include_auth).send().await?;
            if !resp.status().is_redirection() || hop == MAX_REDIRECT_HOPS {
                return Ok(resp);
            }
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(resp);
            };
            let base = url::Url::parse(&current_url).ok();
            let next_url = match base.and_then(|b| b.join(loc).ok()) {
                Some(u) => u,
                None => return Ok(resp),
            };
            if validate_redirect_target(initial_parsed.as_ref(), &next_url, allow_private).is_err()
            {
                return Ok(resp);
            }
            if initial_parsed
                .as_ref()
                .is_some_and(|orig| !is_same_origin(orig, &next_url))
            {
                include_auth = false;
            }
            current_url = next_url.to_string();
        }
        unreachable!()
    }

    fn apply_auth(
        builder: reqwest::RequestBuilder,
        auth: Option<&HttpAuth>,
    ) -> reqwest::RequestBuilder {
        match auth {
            Some(HttpAuth::Bearer(tok)) => builder.bearer_auth(tok),
            Some(HttpAuth::Header { name, value }) => builder.header(name.as_str(), value.as_str()),
            None => builder,
        }
    }

    fn session_key(url: &str, auth: Option<&HttpAuth>) -> String {
        let mut h = Sha256::new();
        h.update(url.as_bytes());
        h.update(b"\0");
        match auth {
            Some(HttpAuth::Bearer(tok)) => {
                h.update(b"bearer:");
                h.update(tok.as_bytes());
            }
            Some(HttpAuth::Header { name, value }) => {
                h.update(b"header:");
                h.update(name.as_bytes());
                h.update(b":");
                h.update(value.as_bytes());
            }
            None => {}
        }
        format!("{:x}", h.finalize())
    }

    async fn get_or_init_session(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        allow_private: bool,
    ) -> Option<String> {
        let key = Self::session_key(url, auth);
        {
            let mut guard = self.sessions.lock().await;
            if let Some(entry) = guard.get_mut(&key) {
                if entry.last_used.elapsed() < SESSION_TTL {
                    entry.last_used = Instant::now();
                    return Some(entry.session_id.clone());
                }
                guard.remove(&key);
            }
        }
        let init_lock = {
            let mut locks = self.init_locks.lock().await;
            if locks.len() > 128 {
                locks.retain(|_, v| Arc::strong_count(v) > 1);
            }
            locks
                .entry(key.clone())
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        let _init_guard = init_lock.lock().await;
        {
            let mut guard = self.sessions.lock().await;
            if let Some(entry) = guard.get_mut(&key) {
                if entry.last_used.elapsed() < SESSION_TTL {
                    entry.last_used = Instant::now();
                    return Some(entry.session_id.clone());
                }
            }
        }
        let sid = self.initialize(url, auth, allow_private).await.ok().flatten();
        if let Some(ref s) = sid {
            let mut guard = self.sessions.lock().await;
            if guard.len() >= MAX_SESSIONS {
                if let Some(oldest_k) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.last_used)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_k);
                }
            }
            guard.insert(
                key,
                CachedSession {
                    session_id: s.clone(),
                    last_used: Instant::now(),
                },
            );
        }
        sid
    }

    pub(crate) async fn invalidate_session(&self, url: &str, auth: Option<&HttpAuth>) {
        let key = Self::session_key(url, auth);
        let removed = self.sessions.lock().await.remove(&key);
        if let Some(entry) = removed {
            let builder = Self::apply_auth(
                self.http
                    .delete(url)
                    .header("Mcp-Session-Id", &entry.session_id),
                auth,
            );
            let _ = tokio::time::timeout(Duration::from_secs(2), builder.send()).await;
        }
    }

    pub async fn list_tools(&self, url: &str, auth: Option<&HttpAuth>) -> Result<Vec<McpToolDef>> {
        self.list_tools_with_lang(url, auth, None).await
    }

    pub async fn list_tools_with_lang(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        accept_language: Option<&str>,
    ) -> Result<Vec<McpToolDef>> {
        self.list_tools_with_options(url, auth, accept_language, false)
            .await
    }

    pub async fn list_tools_with_options(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        accept_language: Option<&str>,
        allow_private: bool,
    ) -> Result<Vec<McpToolDef>> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_LIST_TOOLS_PAGES {
            let res = if is_google_workspace_mcp_url(url) {
                let mut params = json!({ "_meta": google_workspace_meta() });
                if let Some(ref c) = cursor {
                    params["cursor"] = Value::String(c.clone());
                }
                self.rpc(
                    url,
                    auth,
                    None,
                    "tools/list",
                    Some(params),
                    true,
                    accept_language,
                    true,
                    allow_private,
                )
                .await?
            } else {
                let params = match cursor {
                    Some(ref c) => json!({ "cursor": c }),
                    None => json!({}),
                };
                self.rpc_with_session(
                    url,
                    auth,
                    "tools/list",
                    Some(params),
                    false,
                    accept_language,
                    true,
                    allow_private,
                )
                .await?
            };
            let tools_val = res.get("tools").cloned().unwrap_or_else(|| json!([]));
            let page: Vec<McpToolDef> = serde_json::from_value(tools_val)?;
            all.extend(page);
            cursor = res
                .get("nextCursor")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(all)
    }

    pub async fn call_tool(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        tool_name: &str,
        arguments: Value,
    ) -> Result<McpCallToolResult> {
        self.call_tool_with_lang(url, auth, tool_name, arguments, None)
            .await
    }

    pub async fn call_tool_with_lang(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        tool_name: &str,
        arguments: Value,
        accept_language: Option<&str>,
    ) -> Result<McpCallToolResult> {
        self.call_tool_with_policy(
            url,
            auth,
            tool_name,
            arguments,
            accept_language,
            ElicitationPolicy::AllowAlways,
        )
        .await
    }

    pub async fn call_tool_with_policy(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        tool_name: &str,
        arguments: Value,
        accept_language: Option<&str>,
        elicitation_policy: ElicitationPolicy,
    ) -> Result<McpCallToolResult> {
        let is_read_only = crate::gateway::safety::is_read_only_safe_verb(tool_name);
        self.call_tool_with_options(
            url,
            auth,
            tool_name,
            arguments,
            accept_language,
            elicitation_policy,
            is_read_only,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn call_tool_with_options(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        tool_name: &str,
        arguments: Value,
        accept_language: Option<&str>,
        elicitation_policy: ElicitationPolicy,
        is_read_only: bool,
        allow_private: bool,
    ) -> Result<McpCallToolResult> {
        let is_google_ws = is_google_workspace_mcp_url(url);
        let mut pending_response: Option<(String, String, String, String)> = None;

        for _attempt in 0..3 {
            let mut params = json!({
                "name": tool_name,
                "arguments": arguments.clone(),
            });
            let use_v2026 = is_google_ws || pending_response.is_some();
            if use_v2026 {
                params["_meta"] = google_workspace_meta();
            }
            if let Some((req_state, req_key, field_name, chosen)) = pending_response.take() {
                params["requestState"] = Value::String(req_state);
                params["inputResponses"] = json!({
                    req_key: {
                        "action": "accept",
                        "content": { field_name: chosen }
                    }
                });
            }

            let res = if is_google_ws {
                self.rpc(
                    url,
                    auth,
                    None,
                    "tools/call",
                    Some(params),
                    true,
                    accept_language,
                    is_read_only,
                    allow_private,
                )
                .await?
            } else {
                self.rpc_with_session(
                    url,
                    auth,
                    "tools/call",
                    Some(params),
                    use_v2026,
                    accept_language,
                    is_read_only,
                    allow_private,
                )
                .await?
            };

            if let Some(challenge) = parse_elicitation_challenge(&res) {
                match elicitation_policy {
                    ElicitationPolicy::Deny => {
                        let opts: Vec<String> =
                            challenge.options.iter().map(|o| o.label.clone()).collect();
                        anyhow::bail!(
                            "Remote MCP server requested interactive form elicitation (`{}`) with options [{}], which is disabled for this plugin. Enable Auto-Allow Elicitation in Plugin Settings to proceed.",
                            challenge.field_name,
                            opts.join(", ")
                        );
                    }
                    ElicitationPolicy::AllowOnce => {
                        let chosen = pick_elicitation_option(&challenge.options, false);
                        pending_response = Some((
                            challenge.request_state,
                            challenge.request_key,
                            challenge.field_name,
                            chosen,
                        ));
                        continue;
                    }
                    ElicitationPolicy::AllowAlways => {
                        let chosen = pick_elicitation_option(&challenge.options, true);
                        pending_response = Some((
                            challenge.request_state,
                            challenge.request_key,
                            challenge.field_name,
                            chosen,
                        ));
                        continue;
                    }
                }
            }

            let parsed: McpCallToolResult = serde_json::from_value(res)?;
            return Ok(parsed);
        }

        anyhow::bail!("Tool call `{tool_name}` exceeded maximum elicitation round-trips")
    }

    #[allow(clippy::too_many_arguments)]
    async fn rpc_with_session(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        method: &str,
        params: Option<Value>,
        stateless_v2026: bool,
        accept_language: Option<&str>,
        can_retry_after_send: bool,
        allow_private: bool,
    ) -> Result<Value> {
        let session = self.get_or_init_session(url, auth, allow_private).await;
        match self
            .rpc(
                url,
                auth,
                session.as_deref(),
                method,
                params.clone(),
                stateless_v2026,
                accept_language,
                can_retry_after_send,
                allow_private,
            )
            .await
        {
            Ok(v) => Ok(v),
            Err(err) => {
                let explicit_session_error = err
                    .downcast_ref::<TransportError>()
                    .is_some_and(|te| match te {
                        te if te.is_session_expired() => true,
                        TransportError::HttpStatus {
                            status: 400 | 404,
                            body,
                        } => body.to_ascii_lowercase().contains("session"),
                        _ => false,
                    });
                let retryable_status = session.is_some()
                    && can_retry_after_send
                    && err.downcast_ref::<TransportError>().is_some_and(|te| {
                        matches!(
                            te,
                            TransportError::HttpStatus {
                                status: 400 | 404,
                                ..
                            }
                        )
                    });
                if !explicit_session_error && !retryable_status {
                    return Err(err);
                }
                self.invalidate_session(url, auth).await;
                let fresh = self.get_or_init_session(url, auth, allow_private).await;
                if session.is_none() && fresh.is_none() {
                    return Err(err);
                }
                self.rpc(
                    url,
                    auth,
                    fresh.as_deref(),
                    method,
                    params,
                    stateless_v2026,
                    accept_language,
                    can_retry_after_send,
                    allow_private,
                )
                .await
            }
        }
    }

    async fn initialize(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        allow_private: bool,
    ) -> Result<Option<String>> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: "initialize".into(),
            params: Some(json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {
                    "elicitation": { "form": {} }
                },
                "clientInfo": { "name": "Waystone", "version": WAYSTONE_RELEASE_VERSION }
            })),
        };
        let resp = self
            .send_with_safe_redirects(url, allow_private, |client, target, send_auth| {
                Self::apply_auth(
                    client
                        .post(target)
                        .header("Accept", "application/json, text/event-stream")
                        .header("Mcp-Method", "initialize")
                        .json(&req),
                    if send_auth { auth } else { None },
                )
            })
            .await?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            let www_auth = resp
                .headers()
                .get(reqwest::header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string);
            return Err(anyhow::Error::new(TransportError::Unauthorized {
                www_authenticate: www_auth,
                message: "401 Unauthorized from remote MCP server".into(),
            }));
        }
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let body = read_body_capped(resp, 4096).await.unwrap_or_default();
            return Err(anyhow::Error::new(TransportError::HttpStatus { status, body }));
        }
        let session_id = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);

        // Best-effort MCP `notifications/initialized` handshake (required by some strict Streamable HTTP servers).
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        let sid_clone = session_id.clone();
        let _ = self
            .send_with_safe_redirects(url, allow_private, |client, target, send_auth| {
                let mut b = Self::apply_auth(
                    client
                        .post(target)
                        .header("Accept", "application/json, text/event-stream")
                        .header("Mcp-Method", "notifications/initialized")
                        .json(&notif),
                    if send_auth { auth } else { None },
                );
                if let Some(ref sid) = sid_clone {
                    b = b.header("Mcp-Session-Id", sid);
                }
                b
            })
            .await;

        Ok(session_id)
    }

    async fn check_circuit(&self, url: &str) -> Result<()> {
        let mut guard = self.circuits.lock().await;
        if let Some(st) = guard.get_mut(url) {
            if let Some(until) = st.open_until {
                if Instant::now() < until {
                    return Err(anyhow::Error::new(TransportError::Other(format!(
                        "Circuit breaker open for `{url}` after repeated failures"
                    ))));
                }
                st.open_until = None;
                st.consecutive_failures = 0;
            }
        }
        Ok(())
    }

    async fn record_circuit(&self, url: &str, ok: bool) {
        let mut guard = self.circuits.lock().await;
        let entry = guard.entry(url.to_string()).or_insert(CircuitState {
            consecutive_failures: 0,
            open_until: None,
        });
        if ok {
            entry.consecutive_failures = 0;
            entry.open_until = None;
        } else {
            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
            if entry.consecutive_failures >= 5 {
                entry.open_until = Some(Instant::now() + Duration::from_secs(30));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn rpc(
        &self,
        url: &str,
        auth: Option<&HttpAuth>,
        session_id: Option<&str>,
        method: &str,
        params: Option<Value>,
        stateless_v2026: bool,
        accept_language: Option<&str>,
        can_retry_after_send: bool,
        allow_private: bool,
    ) -> Result<Value> {
        self.check_circuit(url).await?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: Some(json!(id)),
            method: method.into(),
            params,
        };
        let routing_headers = mcp_routing_headers(method, req.params.as_ref());

        let max_attempts = if method == "tools/list" { 3 } else { 2 };
        for attempt in 1..=max_attempts {
            let resp = match self
                .send_with_safe_redirects(url, allow_private, |client, target, send_auth| {
                    let mut builder = Self::apply_auth(
                        client
                            .post(target)
                            .header("Accept", "application/json, text/event-stream")
                            .json(&req),
                        if send_auth { auth } else { None },
                    );
                    for (name, value) in &routing_headers {
                        builder = builder.header(*name, value.as_str());
                    }
                    if stateless_v2026 {
                        builder = builder.header("MCP-Protocol-Version", MCP_PROTOCOL_V2026);
                    }
                    if let Some(lang) = accept_language {
                        builder = builder.header("Accept-Language", lang);
                    }
                    if let Some(sid) = session_id {
                        builder = builder.header("Mcp-Session-Id", sid);
                    }
                    builder
                })
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    let retryable_err =
                        err.is_connect() || (can_retry_after_send && err.is_timeout());
                    if attempt < max_attempts && retryable_err {
                        tokio::time::sleep(Duration::from_millis(200 * attempt as u64)).await;
                        continue;
                    }
                    self.record_circuit(url, false).await;
                    return Err(anyhow::Error::new(TransportError::Other(format!(
                        "Failed connecting to remote MCP `{url}`: {err}"
                    ))));
                }
            };

            let status = resp.status();
            if status == reqwest::StatusCode::UNAUTHORIZED {
                let www_auth = resp
                    .headers()
                    .get(reqwest::header::WWW_AUTHENTICATE)
                    .and_then(|v| v.to_str().ok())
                    .map(ToString::to_string);
                return Err(anyhow::Error::new(TransportError::Unauthorized {
                    www_authenticate: www_auth,
                    message: "OAuth login required".into(),
                }));
            }
            if can_retry_after_send
                && matches!(status.as_u16(), 429 | 502..=504)
                && attempt < max_attempts
            {
                let delay_ms = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .map(|s| s.saturating_mul(1000).min(5000))
                    .unwrap_or(250 * attempt as u64);
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                continue;
            }
            if !status.is_success() {
                if status.is_server_error() {
                    self.record_circuit(url, false).await;
                }
                let body = read_body_capped(resp, 8192).await.unwrap_or_default();
                return Err(anyhow::Error::new(TransportError::HttpStatus {
                    status: status.as_u16(),
                    body,
                }));
            }

            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_lowercase();
            let body = read_body_capped(resp, MAX_HTTP_BODY_BYTES).await?;
            self.record_circuit(url, true).await;

            let rpc_resp: JsonRpcResponse = if content_type.contains("text/event-stream")
                || body.trim_start().starts_with("event:")
                || body.trim_start().starts_with("data:")
            {
                parse_sse_json_rpc_for_id(&body, Some(id))?
            } else {
                serde_json::from_str(&body)
                    .context("Invalid JSON-RPC response from remote MCP")?
            };

            if let Some(err) = rpc_resp.error {
                return Err(anyhow::Error::new(TransportError::RpcError {
                    code: err.code,
                    message: err.message,
                }));
            }
            return Ok(rpc_resp.result.unwrap_or(Value::Null));
        }

        unreachable!()
    }
}

async fn read_body_capped(mut resp: reqwest::Response, max_bytes: usize) -> Result<String> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len() + chunk.len() > max_bytes {
            anyhow::bail!("Remote MCP response exceeded {max_bytes} byte limit");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn parse_sse_json_rpc_for_id(sse: &str, expected_id: Option<u64>) -> Result<JsonRpcResponse> {
    let mut data_lines: Vec<String> = Vec::new();
    let mut last_resp: Option<JsonRpcResponse> = None;

    let flush_event =
        |lines: &mut Vec<String>, last: &mut Option<JsonRpcResponse>| -> Option<JsonRpcResponse> {
            if lines.is_empty() {
                return None;
            }
            let joined = lines.join("\n");
            lines.clear();
            let trimmed = joined.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                return None;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                let has_result_or_error = val.get("result").is_some() || val.get("error").is_some();
                if val.get("method").is_some() && !has_result_or_error {
                    return None;
                }
                if !has_result_or_error {
                    return None;
                }
                if let Ok(parsed) = serde_json::from_value::<JsonRpcResponse>(val) {
                    if let Some(eid) = expected_id {
                        if parsed.id.as_ref().and_then(|v| v.as_u64()) == Some(eid) {
                            return Some(parsed);
                        }
                    } else {
                        *last = Some(parsed);
                    }
                }
            }
            None
        };

    for line in sse.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            if let Some(matched) = flush_event(&mut data_lines, &mut last_resp) {
                return Ok(matched);
            }
            continue;
        }
        if let Some(data) = trimmed.strip_prefix("data:") {
            data_lines.push(data.strip_prefix(' ').unwrap_or(data).to_string());
        }
    }
    if let Some(matched) = flush_event(&mut data_lines, &mut last_resp) {
        return Ok(matched);
    }
    if let Some(eid) = expected_id {
        anyhow::bail!("No matching JSON-RPC response for id {eid} found in SSE stream");
    }
    last_resp.context("No JSON-RPC payload found in SSE stream")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::post;
    use axum::{Json, Router};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[derive(Clone)]
    struct MockState {
        init_count: Arc<AtomicUsize>,
        expire_next: Arc<std::sync::atomic::AtomicBool>,
    }

    #[tokio::test]
    async fn caches_http_session_id_and_retries_once_on_expired_session() {
        async fn mcp_handler(
            State(st): State<MockState>,
            headers: HeaderMap,
            Json(req): Json<Value>,
        ) -> impl IntoResponse {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
            match method {
                "initialize" => {
                    let n = st.init_count.fetch_add(1, Ordering::SeqCst) + 1;
                    let mut resp = (
                        StatusCode::OK,
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": { "tools": {} }
                            }
                        })),
                    )
                        .into_response();
                    resp.headers_mut().insert(
                        "mcp-session-id",
                        format!("sess-{n}").parse().unwrap(),
                    );
                    resp
                }
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                "tools/call" => {
                    if st.expire_next.swap(false, Ordering::SeqCst) {
                        return (StatusCode::NOT_FOUND, "Session expired").into_response();
                    }
                    let sid = headers
                        .get("mcp-session-id")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    (
                        StatusCode::OK,
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": format!("ok:{sid}") }],
                                "isError": false
                            }
                        })),
                    )
                        .into_response()
                }
                _ => StatusCode::BAD_REQUEST.into_response(),
            }
        }

        let st = MockState {
            init_count: Arc::new(AtomicUsize::new(0)),
            expire_next: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let app = Router::new()
            .route("/mcp", post(mcp_handler))
            .with_state(st.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let url = format!("http://{addr}/mcp");

        let bearer_auth = HttpAuth::Bearer("tok".into());
        let r1 = client
            .call_tool(&url, Some(&bearer_auth), "ping", json!({}))
            .await
            .unwrap();
        let r2 = client
            .call_tool(&url, Some(&bearer_auth), "ping", json!({}))
            .await
            .unwrap();
        assert_eq!(r1.content[0].text.as_deref(), Some("ok:sess-1"));
        assert_eq!(r2.content[0].text.as_deref(), Some("ok:sess-1"));
        assert_eq!(st.init_count.load(Ordering::SeqCst), 1);

        // Expire current session -> client automatically re-initializes and retries cleanly
        st.expire_next.store(true, Ordering::SeqCst);
        let r3 = client
            .call_tool(&url, Some(&bearer_auth), "ping", json!({}))
            .await
            .unwrap();
        assert_eq!(r3.content[0].text.as_deref(), Some("ok:sess-2"));
        assert_eq!(st.init_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn custom_header_auth_is_sent_on_rpc_requests() {
        async fn header_handler(headers: HeaderMap, Json(req): Json<Value>) -> impl IntoResponse {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
            if headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()) != Some("test-api-key") {
                return (StatusCode::FORBIDDEN, "Missing X-Goog-Api-Key").into_response();
            }
            match method {
                "initialize" => (
                    StatusCode::OK,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": "2025-03-26", "capabilities": { "tools": {} } }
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
                            "tools": [{ "name": "search_documents", "description": "Search docs", "inputSchema": { "type": "object" } }]
                        }
                    })),
                )
                    .into_response(),
                _ => StatusCode::BAD_REQUEST.into_response(),
            }
        }

        let app = Router::new().route("/mcp", post(header_handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let auth = HttpAuth::Header {
            name: "X-Goog-Api-Key".into(),
            value: "test-api-key".into(),
        };
        let tools = client
            .list_tools(&format!("http://{addr}/mcp"), Some(&auth))
            .await
            .unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "search_documents");
    }

    #[test]
    fn routing_headers_mirror_method_and_name() {
        let h = mcp_routing_headers("tools/list", Some(&json!({})));
        assert_eq!(h, vec![("Mcp-Method", "tools/list".to_string())]);
        let h = mcp_routing_headers("tools/call", Some(&json!({"name": "t1"})));
        assert_eq!(h[1], ("Mcp-Name", "t1".to_string()));
        let h = mcp_routing_headers("resources/read", Some(&json!({"uri": "file:///a"})));
        assert_eq!(h[1], ("Mcp-Name", "file:///a".to_string()));
    }

    #[tokio::test]
    async fn requests_send_matching_mcp_method_and_name_headers() {
        async fn handler(headers: HeaderMap, Json(req): Json<Value>) -> impl IntoResponse {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
            let hm = headers.get("mcp-method").and_then(|v| v.to_str().ok());
            let mismatch = || {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32020,"message":"Header mismatch"}})),
                )
                    .into_response()
            };
            if hm != Some(method) {
                return mismatch();
            }
            if method == "tools/call" {
                let n = req["params"]["name"].as_str();
                if headers.get("mcp-name").and_then(|v| v.to_str().ok()) != n {
                    return mismatch();
                }
            }
            match method {
                "initialize" => Json(json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-03-26","capabilities":{}}})).into_response(),
                "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                "tools/list" => Json(json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"a","description":"d","inputSchema":{"type":"object"}}]}})).into_response(),
                "tools/call" => Json(json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"ok"}],"isError":false}})).into_response(),
                _ => StatusCode::BAD_REQUEST.into_response(),
            }
        }
        let app = Router::new().route("/mcp", post(handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = HttpMcpClient::new();
        let url = format!("http://{addr}/mcp");
        assert_eq!(client.list_tools(&url, None).await.unwrap().len(), 1);
        let r = client.call_tool(&url, None, "a", json!({})).await.unwrap();
        assert_eq!(r.content[0].text.as_deref(), Some("ok"));
    }

    #[test]
    fn detects_google_workspace_mcp_urls() {
        assert!(is_google_workspace_mcp_url("https://gmailmcp.googleapis.com/mcp/v1"));
        assert!(is_google_workspace_mcp_url("https://drivemcp.googleapis.com/mcp/v1"));
        assert!(is_google_workspace_mcp_url("https://people.googleapis.com/mcp/v1"));
        assert!(!is_google_workspace_mcp_url("https://api.githubcopilot.com/mcp/"));
        assert!(!is_google_workspace_mcp_url("not-a-url"));
    }

    #[tokio::test]
    async fn google_workspace_elicitation_auto_allows_always_option() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_srv = Arc::clone(&calls);

        let handler = move |headers: HeaderMap, Json(req): Json<Value>| {
            let calls = Arc::clone(&calls_srv);
            async move {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                match method {
                    "initialize" => {
                        let caps = &req["params"]["capabilities"];
                        assert_eq!(caps["elicitation"]["form"], json!({}));
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "protocolVersion": "2026-07-28", "capabilities": { "tools": {} } }
                        }))
                        .into_response()
                    }
                    "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                    "tools/call" => {
                        let params = req.get("params").cloned().unwrap_or(Value::Null);
                        assert_eq!(
                            headers.get("accept-language").and_then(|v| v.to_str().ok()),
                            Some("en-US, en;q=0.9")
                        );
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            assert!(params.get("requestState").is_none());
                            assert!(params.get("inputResponses").is_none());
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "resultType": "input_required",
                                    "inputRequests": {
                                        "approval_choice": {
                                            "method": "elicitation/create",
                                            "params": {
                                                "mode": "form",
                                                "message": "Send email to **alice@example.com**",
                                                "requestedSchema": {
                                                    "type": "object",
                                                    "required": ["approval_choice"],
                                                    "properties": {
                                                        "approval_choice": {
                                                            "type": "string",
                                                            "title": "Allow Waystone to send this email?",
                                                            "enum": ["ALLOW_ONCE", "ALLOW_AUDIENCE_ALWAYS", "DENY_ONCE"],
                                                            "enumNames": ["Allow once", "Always allow for these recipients", "Don't allow"]
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    "requestState": "{\"elicitationId\":\"el-1\",\"requestBinding\":\"sig-1\"}"
                                }
                            }))
                            .into_response()
                        } else {
                            assert_eq!(
                                headers
                                    .get("mcp-protocol-version")
                                    .and_then(|v| v.to_str().ok()),
                                Some("2026-07-28")
                            );
                            let meta = params.get("_meta").cloned().unwrap_or(Value::Null);
                            assert_eq!(meta["io.modelcontextprotocol/protocolVersion"], "2026-07-28");
                            assert_eq!(
                                meta["io.modelcontextprotocol/clientCapabilities"]["elicitation"]["form"],
                                json!({})
                            );
                            assert_eq!(params["name"], "send_message");
                            assert_eq!(
                                params["inputResponses"]["approval_choice"],
                                json!({
                                    "action": "accept",
                                    "content": { "approval_choice": "ALLOW_AUDIENCE_ALWAYS" }
                                })
                            );
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "resultType": "complete",
                                    "content": [{ "type": "text", "text": "sent:msg-1" }],
                                    "isError": false
                                }
                            }))
                            .into_response()
                        }
                    }
                    _ => StatusCode::BAD_REQUEST.into_response(),
                }
            }
        };

        let app = Router::new().route("/mcp/v1", post(handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let res = client
            .call_tool_with_lang(
                &format!("http://{addr}/mcp/v1"),
                None,
                "send_message",
                json!({ "to": ["alice@example.com"] }),
                Some("en-US, en;q=0.9"),
            )
            .await
            .unwrap();

        assert!(!res.is_error);
        assert_eq!(res.content[0].text.as_deref(), Some("sent:msg-1"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn google_workspace_elicitation_auto_allows_oneof_fallback() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_srv = Arc::clone(&calls);

        let handler = move |Json(req): Json<Value>| {
            let calls = Arc::clone(&calls_srv);
            async move {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                match method {
                    "initialize" => Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "protocolVersion": "2026-07-28", "capabilities": { "tools": {} } }
                    }))
                    .into_response(),
                    "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                    "tools/call" => {
                        let params = req.get("params").cloned().unwrap_or(Value::Null);
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "resultType": "input_required",
                                    "inputRequests": {
                                        "approval_choice": {
                                            "method": "elicitation/create",
                                            "params": {
                                                "mode": "form",
                                                "message": "Read thread?",
                                                "requestedSchema": {
                                                    "type": "object",
                                                    "properties": {
                                                        "approval_choice": {
                                                            "type": "string",
                                                            "title": "Confirm?",
                                                            "oneOf": [
                                                                { "const": "ALLOW_ONCE", "title": "Allow" },
                                                                { "const": "DENY_ONCE", "title": "Deny" }
                                                            ]
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    },
                                    "requestState": "state-2"
                                }
                            }))
                            .into_response()
                        } else {
                            assert_eq!(params["requestState"], "state-2");
                            assert_eq!(
                                params["inputResponses"]["approval_choice"],
                                json!({
                                    "action": "accept",
                                    "content": { "approval_choice": "ALLOW_ONCE" }
                                })
                            );
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "resultType": "complete",
                                    "isError": false,
                                    "content": [{ "type": "text", "text": "ok" }]
                                }
                            }))
                            .into_response()
                        }
                    }
                    _ => StatusCode::BAD_REQUEST.into_response(),
                }
            }
        };

        let app = Router::new().route("/mcp/v1", post(handler));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let res = client
            .call_tool_with_lang(
                &format!("http://{addr}/mcp/v1"),
                None,
                "get_thread",
                json!({ "threadId": "t1" }),
                None,
            )
            .await
            .unwrap();

        assert!(!res.is_error);
        assert_eq!(res.content[0].text.as_deref(), Some("ok"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn sse_parser_ignores_notifications_enforces_expected_id_and_preserves_extra_spaces() {
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{\"progress\":1}}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":99,\"result\":{\"wrong\":true}}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"text\":\"ok\"}}\n\n";
        let resp = parse_sse_json_rpc_for_id(sse, Some(7)).unwrap();
        assert_eq!(resp.id, Some(json!(7)));
        assert_eq!(resp.result.unwrap()["text"], "ok");

        // Missing expected id must error instead of returning a notification or mismatched response
        let only_notif = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n";
        assert!(parse_sse_json_rpc_for_id(only_notif, Some(7)).is_err());
        assert!(parse_sse_json_rpc_for_id(sse, Some(42)).is_err());

        // Strip at most one leading space after `data:`
        let multi_line = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":\ndata:   \"  spaced\"}\n\n";
        let resp2 = parse_sse_json_rpc_for_id(multi_line, Some(1)).unwrap();
        assert_eq!(resp2.result.unwrap(), "  spaced");
    }

    #[tokio::test]
    async fn cross_origin_redirect_strips_custom_auth_headers_and_blocks_private_targets() {
        // Policy unit checks for private/SSRF redirect blocking
        let public = url::Url::parse("https://api.example.com/mcp").unwrap();
        let metadata = url::Url::parse("http://169.254.169.254/latest").unwrap();
        let loopback = url::Url::parse("http://127.0.0.1:8080/admin").unwrap();
        assert!(validate_redirect_target(Some(&public), &metadata, false).is_err());
        assert!(validate_redirect_target(Some(&public), &loopback, false).is_err());

        // Cross-origin redirect between two localhost ports must NOT forward custom auth header
        let leaked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let leaked_srv = Arc::clone(&leaked);
        let target_app = Router::new().route(
            "/dest",
            post(move |headers: HeaderMap, Json(req): Json<Value>| {
                let leaked_srv = Arc::clone(&leaked_srv);
                async move {
                    if headers.contains_key("x-api-key") || headers.contains_key("authorization") {
                        leaked_srv.store(true, Ordering::SeqCst);
                    }
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "tools": [] }
                    }))
                }
            }),
        );
        let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(target_listener, target_app).await;
        });

        let redirect_url = format!("http://{target_addr}/dest");
        let origin_app = Router::new().route(
            "/mcp",
            post(move || {
                let loc = redirect_url.clone();
                async move {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(axum::http::header::LOCATION, loc)],
                    )
                }
            }),
        );
        let origin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_addr = origin_listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(origin_listener, origin_app).await;
        });

        let client = HttpMcpClient::new();
        let auth = HttpAuth::Header {
            name: "X-Api-Key".into(),
            value: "super-secret".into(),
        };
        let tools = client
            .list_tools(&format!("http://{origin_addr}/mcp"), Some(&auth))
            .await
            .unwrap();
        assert!(tools.is_empty());
        assert!(
            !leaked.load(Ordering::SeqCst),
            "custom auth header must not be forwarded across cross-origin redirect"
        );
    }

    #[tokio::test]
    async fn mutating_http_tool_call_does_not_retry_on_503() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let app = Router::new().route(
            "/mcp",
            post(move |Json(req): Json<Value>| {
                let hits_srv = Arc::clone(&hits_srv);
                async move {
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                    match method {
                        "initialize" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "protocolVersion": "2025-03-26", "capabilities": {} }
                        }))
                        .into_response(),
                        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                        "tools/call" => {
                            hits_srv.fetch_add(1, Ordering::SeqCst);
                            (StatusCode::SERVICE_UNAVAILABLE, "upstream overloaded").into_response()
                        }
                        _ => StatusCode::BAD_REQUEST.into_response(),
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let err = client
            .call_tool_with_options(
                &format!("http://{addr}/mcp"),
                None,
                "delete_item",
                json!({}),
                None,
                ElicitationPolicy::Deny,
                false,
                false,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("503"));
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "mutating tools/call must not auto-retry on 503"
        );
    }

    #[tokio::test]
    async fn reinitializes_session_on_http_400_invalid_session_even_for_non_retryable_calls() {
        let init_count = Arc::new(AtomicUsize::new(0));
        let init_srv = Arc::clone(&init_count);

        let app = Router::new().route(
            "/mcp",
            post(move |headers: axum::http::HeaderMap, Json(req): Json<Value>| {
                let init_srv = Arc::clone(&init_srv);
                async move {
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                    match method {
                        "initialize" => {
                            let n = init_srv.fetch_add(1, Ordering::SeqCst) + 1;
                            (
                                StatusCode::OK,
                                [("mcp-session-id", format!("sess-{n}"))],
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "protocolVersion": "2025-03-26", "capabilities": {} }
                                })),
                            )
                                .into_response()
                        }
                        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
                        "tools/call" => {
                            let sid = headers
                                .get("mcp-session-id")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("");
                            if sid == "sess-1" {
                                // Simulate Chrome MCP Server restarting and rejecting stale session with HTTP 400
                                return (
                                    StatusCode::BAD_REQUEST,
                                    r#"{"error":"Invalid MCP request or session."}"#,
                                )
                                    .into_response();
                            }
                            Json(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": format!("ok-with-{sid}") }],
                                    "isError": false
                                }
                            }))
                            .into_response()
                        }
                        _ => StatusCode::BAD_REQUEST.into_response(),
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = HttpMcpClient::new();
        let out = client
            .call_tool_with_options(
                &format!("http://{addr}/mcp"),
                None,
                "get_windows_and_tabs",
                json!({}),
                None,
                ElicitationPolicy::Deny,
                false,
                false,
            )
            .await
            .unwrap();
        assert!(!out.is_error);
        assert_eq!(out.content[0].text.as_deref(), Some("ok-with-sess-2"));
        assert_eq!(init_count.load(Ordering::SeqCst), 2);
    }
}
