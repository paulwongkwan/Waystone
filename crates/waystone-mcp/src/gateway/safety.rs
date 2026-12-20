use anyhow::Result;
use std::net::IpAddr;
use url::Url;
use waystone_core::ToolAnnotations;

/// Returns true when a tool name contains mutating/destructive action verbs.
pub fn is_write_or_destructive_tool(tool_name: &str) -> bool {
    const WRITE_VERBS: &[&str] = &[
        "write", "create", "delete", "remove", "drop", "update", "edit", "modify", "send",
        "post", "put", "patch", "append", "insert", "merge", "push", "deploy", "publish",
        "refund", "charge", "cancel", "revoke", "archive", "trash", "move", "rename",
        "clear", "reset", "destroy", "kill", "close", "draft", "compose", "reply",
        "forward", "share", "grant", "set", "add", "execute", "exec", "eval", "click",
        "type", "fill", "submit", "navigate", "upload", "press", "drag", "scroll", "perform",
        "focus", "hover", "batch", "run", "commit", "approve", "invite", "transfer", "trigger",
    ];
    tokenize_tool_name(tool_name)
        .iter()
        .any(|t| WRITE_VERBS.contains(&t.as_str()))
}

/// Conservative read-only verb allowlist used when MCP annotations are absent in Read-Only Safe Mode.
pub fn is_read_only_safe_verb(tool_name: &str) -> bool {
    const READ_VERBS: &[&str] = &[
        "get", "list", "read", "search", "find", "query", "fetch", "inspect", "describe",
        "show", "view", "check", "status", "health", "ping", "count", "stats", "facets",
        "owners", "lookup", "resolve", "wait", "capture", "annotate",
    ];
    let tokens = tokenize_tool_name(tool_name);
    if tokens.is_empty() {
        return false;
    }
    READ_VERBS.contains(&tokens[0].as_str()) && !is_write_or_destructive_tool(tool_name)
}

/// Determines whether a tool is mutating/destructive, preferring MCP `annotations` when present.
pub fn is_tool_mutating_with_annotations(
    tool_name: &str,
    annotations: Option<&ToolAnnotations>,
    strict_safe_mode: bool,
) -> bool {
    if let Some(ann) = annotations {
        if ann.destructive_hint == Some(true) {
            return true;
        }
        if ann.read_only_hint == Some(true) {
            return false;
        }
        if ann.read_only_hint == Some(false) {
            return true;
        }
    }
    if is_write_or_destructive_tool(tool_name) {
        return true;
    }
    if strict_safe_mode {
        // In Read-Only Safe Mode with no annotations, require a known read-only leading verb
        return !is_read_only_safe_verb(tool_name);
    }
    false
}

fn tokenize_tool_name(tool_name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in tool_name.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(cur.to_ascii_lowercase());
                cur.clear();
            }
        } else {
            if ch.is_ascii_uppercase() && !cur.is_empty() {
                tokens.push(cur.to_ascii_lowercase());
                cur.clear();
            }
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur.to_ascii_lowercase());
    }
    tokens
}

pub fn is_disallowed_remote_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Validates a remote MCP server URL against SSRF targets unless `allow_private` is enabled.
pub fn validate_remote_mcp_url(raw: &str, allow_private: bool) -> Result<Url> {
    let parsed = Url::parse(raw.trim()).map_err(|e| anyhow::anyhow!("Invalid remote MCP URL: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("Remote MCP URL missing host"))?;
    let is_loopback_name = host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "[::1]"
        || host == "::1";

    match parsed.scheme() {
        "https" => {}
        "http" if allow_private || is_loopback_name => {}
        other => anyhow::bail!("Remote MCP URL must use https:// (got '{other}')"),
    }

    if !allow_private {
        if is_loopback_name || host.ends_with(".local") || host.ends_with(".internal") {
            anyhow::bail!("Remote MCP URL targets a local/internal host (`{host}`)");
        }
        if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
            if is_disallowed_remote_ip(ip) {
                anyhow::bail!("Remote MCP URL targets a disallowed private/loopback/metadata IP (`{ip}`)");
            }
        }
    }
    Ok(parsed)
}
