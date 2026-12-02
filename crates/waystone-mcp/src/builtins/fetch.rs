use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;

use crate::protocol::{McpCallToolResult, McpToolDef};

const MAX_FETCH_BODY_BYTES: usize = 5 * 1024 * 1024;

fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent("Waystone/0.1 (Windows MCP Gateway)")
            .build()
            .unwrap_or_default()
    })
}

pub fn tools() -> Vec<McpToolDef> {
    vec![McpToolDef {
        name: "fetch_url".into(),
        description: Some(
            "Fetch an HTTP/HTTPS web page and return clean extracted text/Markdown."
                .into(),
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "HTTP or HTTPS URL to fetch" },
                "max_chars": { "type": "integer", "minimum": 500, "maximum": 100000, "description": "Max returned characters (default 24000)" }
            },
            "required": ["url"]
        }),
    }]
}

pub async fn call(tool_name: &str, args: Value) -> Result<McpCallToolResult> {
    if tool_name != "fetch_url" {
        return Ok(McpCallToolResult::error(format!(
            "Unknown fetch tool: {tool_name}"
        )));
    }
    let url = args
        .get("url")
        .and_then(|v| v.as_str())
        .context("Missing `url`")?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Ok(McpCallToolResult::error(
            "Only http:// and https:// URLs are supported",
        ));
    }
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .unwrap_or(24_000)
        .clamp(500, 100_000) as usize;

    let mut resp = shared_http_client().get(url).send().await?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();

    let mut raw_bytes = Vec::new();
    let mut size_capped = false;
    while let Some(chunk) = resp.chunk().await? {
        let remaining = MAX_FETCH_BODY_BYTES.saturating_sub(raw_bytes.len());
        if remaining == 0 {
            size_capped = true;
            break;
        }
        if chunk.len() > remaining {
            raw_bytes.extend_from_slice(&chunk[..remaining]);
            size_capped = true;
            break;
        }
        raw_bytes.extend_from_slice(&chunk);
    }
    let body = String::from_utf8_lossy(&raw_bytes).into_owned();

    let cleaned = if content_type.contains("html") || body.trim_start().starts_with('<') {
        strip_html_to_text(&body)
    } else {
        body
    };

    let truncated: String = cleaned.chars().take(max_chars).collect();
    Ok(McpCallToolResult::json_text(&json!({
        "url": url,
        "status": status,
        "truncated": size_capped || cleaned.chars().count() > max_chars,
        "content": truncated
    })))
}

fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .as_bytes()
        .get(..needle.len())
        .map(|b| b.eq_ignore_ascii_case(needle.as_bytes()))
        .unwrap_or(false)
}

fn strip_html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 3);
    let mut i = 0usize;
    let mut in_tag = false;
    let mut skip_tag: Option<&str> = None;

    while i < html.len() {
        let rest = &html[i..];
        if let Some(end_tag) = skip_tag {
            if starts_with_ignore_ascii_case(rest, end_tag) {
                skip_tag = None;
                i += end_tag.len();
                continue;
            }
            if let Some(ch) = rest.chars().next() {
                i += ch.len_utf8();
            } else {
                break;
            }
            continue;
        }
        if starts_with_ignore_ascii_case(rest, "<script") {
            skip_tag = Some("</script>");
            i += 7;
            continue;
        }
        if starts_with_ignore_ascii_case(rest, "<style") {
            skip_tag = Some("</style>");
            i += 6;
            continue;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch == '<' {
            in_tag = true;
            if starts_with_ignore_ascii_case(rest, "<br")
                || starts_with_ignore_ascii_case(rest, "</p")
                || starts_with_ignore_ascii_case(rest, "</div")
                || starts_with_ignore_ascii_case(rest, "</li")
                || starts_with_ignore_ascii_case(rest, "</h")
            {
                out.push('\n');
            }
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
        }
        i += ch.len_utf8();
    }

    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");

    decoded
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_html_handles_non_ascii_and_scripts_without_panicking() {
        let html = "<html><head><style>body{/* İ ẞ 🚀 */}</style></head><body><h1>İzmir &amp; Straße</h1><script>var s='İ🚀ẞ';</script><p>Hello 🌍</p></body></html>";
        let text = strip_html_to_text(html);
        assert!(text.contains("İzmir & Straße"));
        assert!(text.contains("Hello 🌍"));
        assert!(!text.contains("var s="));
    }
}
