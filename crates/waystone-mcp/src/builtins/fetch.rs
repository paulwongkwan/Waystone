use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

use crate::protocol::{McpCallToolResult, McpToolDef};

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

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("Waystone/0.1 (Windows MCP Gateway)")
        .build()?;

    let resp = client.get(url).send().await?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    let body = resp.text().await?;

    let cleaned = if content_type.contains("html") || body.trim_start().starts_with('<') {
        strip_html_to_text(&body)
    } else {
        body
    };

    let truncated: String = cleaned.chars().take(max_chars).collect();
    Ok(McpCallToolResult::json_text(&json!({
        "url": url,
        "status": status,
        "truncated": cleaned.chars().count() > max_chars,
        "content": truncated
    })))
}

fn strip_html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 3);
    let lower = html.to_lowercase();
    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut in_tag = false;
    let mut skip_tag: Option<&str> = None;

    while i < bytes.len() {
        if let Some(end_tag) = skip_tag {
            if lower[i..].starts_with(end_tag) {
                skip_tag = None;
                i += end_tag.len();
                continue;
            }
            i += 1;
            continue;
        }
        if lower[i..].starts_with("<script") {
            skip_tag = Some("</script>");
            i += 7;
            continue;
        }
        if lower[i..].starts_with("<style") {
            skip_tag = Some("</style>");
            i += 6;
            continue;
        }
        let ch = html[i..].chars().next().unwrap();
        if ch == '<' {
            in_tag = true;
            if lower[i..].starts_with("<br")
                || lower[i..].starts_with("</p")
                || lower[i..].starts_with("</div")
                || lower[i..].starts_with("</li")
                || lower[i..].starts_with("</h")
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
