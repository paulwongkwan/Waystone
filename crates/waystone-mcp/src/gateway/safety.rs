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
    if tool_name == "element_at_point" {
        return true;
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

fn is_disallowed_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let octets = v4.octets();
    let is_this_network = octets[0] == 0; // 0.0.0.0/8
    let is_cgnat = octets[0] == 100 && (octets[1] & 0xc0) == 64; // 100.64.0.0/10
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_multicast()
        || v4.is_broadcast()
        || is_this_network
        || is_cgnat
}

pub fn is_disallowed_remote_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ipv4(mapped);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Validates a remote MCP server URL against SSRF targets unless `allow_private` is enabled.
/// Loopback hosts (`localhost`, `*.localhost`, `127.0.0.0/8`, `::1`) are always permitted so local
/// MCP servers work out of the box.
pub fn validate_remote_mcp_url(raw: &str, allow_private: bool) -> Result<Url> {
    let parsed = Url::parse(raw.trim()).map_err(|e| anyhow::anyhow!("Invalid remote MCP URL: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("Remote MCP URL missing host"))?;
    let host_unbracketed = host.trim_matches(['[', ']']);
    let host_norm = host_unbracketed.trim_end_matches('.').to_ascii_lowercase();
    let parsed_ip = host_unbracketed.parse::<IpAddr>().ok();
    let is_loopback = host_norm == "localhost"
        || host_norm.ends_with(".localhost")
        || parsed_ip.is_some_and(|ip| ip.is_loopback());

    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback || allow_private => {}
        other => anyhow::bail!(
            "Remote MCP URL must use https:// (or http:// for localhost / when private URLs are enabled; got '{other}')"
        ),
    }

    if !allow_private && !is_loopback {
        if host_norm == "local"
            || host_norm.ends_with(".local")
            || host_norm == "internal"
            || host_norm.ends_with(".internal")
        {
            anyhow::bail!(
                "Remote MCP URL targets a local/internal host (`{host}`). Enable \"Allow private / LAN HTTP URLs for agent-added custom MCP plugins\" (`allow_private_remote_mcp`) in Settings to allow LAN/internal hosts."
            );
        }
        if let Some(ip) = parsed_ip {
            if is_disallowed_remote_ip(ip) {
                anyhow::bail!(
                    "Remote MCP URL targets a disallowed private/metadata IP (`{ip}`). Enable \"Allow private / LAN HTTP URLs for agent-added custom MCP plugins\" (`allow_private_remote_mcp`) in Settings to allow LAN servers."
                );
            }
        }
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_remote_mcp_url_allows_loopback_by_default() {
        for url in [
            "http://localhost:3000/mcp",
            "http://127.0.0.1:12306/mcp",
            "http://127.0.0.2:8080/mcp",
            "http://[::1]:8080/mcp",
            "https://localhost:8443/mcp",
            "http://app.localhost:9000/mcp",
            "https://example.com/mcp",
        ] {
            assert!(
                validate_remote_mcp_url(url, false).is_ok(),
                "expected allowed by default: {url}"
            );
        }

        // Non-loopback http:// rejected by default
        assert!(validate_remote_mcp_url("http://example.com/mcp", false).is_err());

        // Private / LAN / metadata rejected by default, allowed when allow_private = true
        for url in [
            "http://192.168.1.50:8080/mcp",
            "http://169.254.169.254/latest",
            "http://nas.local:8080/mcp",
        ] {
            assert!(
                validate_remote_mcp_url(url, false).is_err(),
                "expected rejected by default: {url}"
            );
            assert!(
                validate_remote_mcp_url(url, true).is_ok(),
                "expected allowed when allow_private=true: {url}"
            );
        }

        // IPv4-mapped IPv6, CGNAT, 0.0.0.0/8, multicast, trailing-dot .local/.internal
        for url in [
            "https://[::ffff:169.254.169.254]/latest",
            "https://[::ffff:127.0.0.1]/mcp",
            "https://[::ffff:10.0.0.1]/mcp",
            "https://100.64.0.1/mcp",
            "https://100.127.255.254/mcp",
            "https://0.1.2.3/mcp",
            "https://224.0.0.1/mcp",
            "https://nas.local./mcp",
            "https://metadata.google.internal./mcp",
        ] {
            assert!(
                validate_remote_mcp_url(url, false).is_err(),
                "expected SSRF target rejected: {url}"
            );
        }
        // Trailing-dot localhost still recognized as loopback
        assert!(validate_remote_mcp_url("http://localhost.:8080/mcp", false).is_ok());
    }
}
