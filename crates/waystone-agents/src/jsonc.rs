use anyhow::{Context, Result};
use serde_json::Value;

/// Strips UTF-8 BOM, `//` line comments, `/* ... */` block comments, and trailing commas
/// outside of string literals so JSONC/relaxed JSON can be parsed by `serde_json`.
pub fn strip_jsonc(raw: &str) -> String {
    let input = raw.trim_start_matches('\u{feff}');
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut no_comments = String::with_capacity(len);
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < len {
        let b = bytes[i];
        if in_string {
            let ch = input[i..].chars().next().unwrap();
            no_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }

        if b == b'"' {
            in_string = true;
            no_comments.push('"');
            i += 1;
            continue;
        }

        if b == b'/' && i + 1 < len {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            } else if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    if bytes[i] == b'\n' {
                        no_comments.push('\n');
                    }
                    i += 1;
                }
                i = (i + 2).min(len);
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        no_comments.push(ch);
        i += ch.len_utf8();
    }

    // Second pass: remove trailing commas before `}` or `]` outside strings.
    let nc_bytes = no_comments.as_bytes();
    let nc_len = nc_bytes.len();
    let mut out = String::with_capacity(nc_len);
    i = 0;
    in_string = false;
    escaped = false;

    while i < nc_len {
        let ch = no_comments[i..].chars().next().unwrap();
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }

        if ch == '"' {
            in_string = true;
            out.push('"');
            i += 1;
            continue;
        }

        if ch == ',' {
            let mut j = i + 1;
            while j < nc_len && nc_bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < nc_len && (nc_bytes[j] == b'}' || nc_bytes[j] == b']') {
                i += 1;
                continue;
            }
        }

        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

pub fn parse_jsonc(raw: &str) -> Result<Value> {
    let cleaned = strip_jsonc(raw);
    if cleaned.trim().is_empty() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    serde_json::from_str::<Value>(&cleaned).context("Invalid JSON/JSONC content")
}

#[derive(Debug, Clone, Copy)]
struct PropSpan {
    /// Start byte offset of the property key `"`
    key_start: usize,
    /// Start byte offset of the property value
    val_start: usize,
    /// End byte offset of the property value (exclusive)
    val_end: usize,
}

fn skip_ws_and_comments(s: &str, mut i: usize) -> usize {
    let b = s.as_bytes();
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            i += 2;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else {
            break;
        }
    }
    i
}

fn scan_string_end(s: &str, start_quote: usize) -> Option<usize> {
    let mut i = start_quote + 1;
    let mut escaped = false;
    while i < s.len() {
        let ch = s[i..].chars().next()?;
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(i + 1);
        }
        i += ch.len_utf8();
    }
    None
}

fn scan_value_end(s: &str, start: usize) -> Option<usize> {
    let b = s.as_bytes();
    if start >= b.len() {
        return None;
    }
    match b[start] {
        b'"' => scan_string_end(s, start),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut i = start;
            while i < b.len() {
                if b[i] == b'"' {
                    i = scan_string_end(s, i)?;
                    continue;
                }
                if b[i] == b'/' && i + 1 < b.len() && (b[i + 1] == b'/' || b[i + 1] == b'*') {
                    i = skip_ws_and_comments(s, i);
                    continue;
                }
                if b[i] == b'{' || b[i] == b'[' {
                    depth += 1;
                } else if b[i] == b'}' || b[i] == b']' {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i + 1);
                    }
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut i = start;
            while i < b.len()
                && !b[i].is_ascii_whitespace()
                && b[i] != b','
                && b[i] != b'}'
                && b[i] != b']'
                && !(b[i] == b'/' && i + 1 < b.len() && (b[i + 1] == b'/' || b[i + 1] == b'*'))
            {
                i += 1;
            }
            Some(i)
        }
    }
}

/// Lists direct property spans of a JSON/JSONC object whose `{` is at `obj_open`,
/// returning `(properties, obj_close_brace_index)`.
fn scan_object_properties(s: &str, obj_open: usize) -> Option<(Vec<(String, PropSpan)>, usize)> {
    let b = s.as_bytes();
    if b.get(obj_open).copied() != Some(b'{') {
        return None;
    }
    let mut props = Vec::new();
    let mut i = skip_ws_and_comments(s, obj_open + 1);
    while i < b.len() {
        if b[i] == b'}' {
            return Some((props, i));
        }
        if b[i] == b',' {
            i = skip_ws_and_comments(s, i + 1);
            continue;
        }
        if b[i] != b'"' {
            return None;
        }
        let key_start = i;
        let key_end = scan_string_end(s, key_start)?;
        let key: String = serde_json::from_str(&s[key_start..key_end]).ok()?;
        i = skip_ws_and_comments(s, key_end);
        if b.get(i).copied() != Some(b':') {
            return None;
        }
        let val_start = skip_ws_and_comments(s, i + 1);
        let val_end = scan_value_end(s, val_start)?;
        props.push((
            key,
            PropSpan {
                key_start,
                val_start,
                val_end,
            },
        ));
        i = skip_ws_and_comments(s, val_end);
        if b.get(i).copied() == Some(b',') {
            i = skip_ws_and_comments(s, i + 1);
        }
    }
    None
}

fn format_indented_json(val: &Value, indent: &str, nl: &str) -> String {
    let pretty = serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".to_string());
    let mut out = String::new();
    for (idx, line) in pretty.lines().enumerate() {
        if idx > 0 {
            out.push_str(nl);
            out.push_str(indent);
        }
        out.push_str(line);
    }
    out
}

fn detect_line_indent(s: &str, pos: usize) -> String {
    let line_start = s[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    s[line_start..pos]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn insert_property_into_object(
    s: &str,
    obj_open: usize,
    obj_close: usize,
    props: &[(String, PropSpan)],
    key: &str,
    val: &Value,
    nl: &str,
) -> String {
    let base_indent = detect_line_indent(s, obj_open);
    let prop_indent = props
        .last()
        .map(|(_, p)| detect_line_indent(s, p.key_start))
        .filter(|ind| !ind.is_empty())
        .unwrap_or_else(|| format!("{base_indent}  "));
    let formatted_val = format_indented_json(val, &prop_indent, nl);
    let key_json = serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""));
    let new_prop = format!("{prop_indent}{key_json}: {formatted_val}");

    if let Some((_, last)) = props.last() {
        let after_val = skip_ws_and_comments(s, last.val_end);
        let has_trailing_comma = s.as_bytes().get(after_val).copied() == Some(b',');
        let insert_at = if has_trailing_comma {
            after_val + 1
        } else {
            last.val_end
        };
        let comma_prefix = if has_trailing_comma { "" } else { "," };
        let mut out = String::with_capacity(s.len() + new_prop.len() + 16);
        out.push_str(&s[..insert_at]);
        out.push_str(comma_prefix);
        out.push_str(nl);
        out.push_str(&new_prop);
        out.push_str(&s[insert_at..]);
        out
    } else {
        // Empty object `{}` or `{ /* comment */ }`
        let between = &s[obj_open + 1..obj_close];
        let mut out = String::with_capacity(s.len() + new_prop.len() + 16);
        out.push_str(&s[..obj_open + 1]);
        if between.trim().is_empty() {
            out.push_str(nl);
            out.push_str(&new_prop);
            out.push_str(nl);
            out.push_str(&base_indent);
        } else {
            out.push_str(between.trim_end());
            out.push_str(nl);
            out.push_str(&new_prop);
            out.push_str(nl);
            out.push_str(&base_indent);
        }
        out.push_str(&s[obj_close..]);
        out
    }
}

fn remove_property_from_object(
    s: &str,
    props: &[(String, PropSpan)],
    idx: usize,
) -> String {
    let (_, target) = &props[idx];
    let b = s.as_bytes();
    let after_val = skip_ws_and_comments(s, target.val_end);
    let has_trailing_comma = b.get(after_val).copied() == Some(b',');

    let mut cut_start = target.key_start;
    let mut cut_end = if has_trailing_comma {
        after_val + 1
    } else {
        target.val_end
    };

    // Expand backwards to start of line if only whitespace precedes the key on its line.
    let line_start = s[..cut_start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    if s[line_start..cut_start].chars().all(|c| c == ' ' || c == '\t') {
        cut_start = line_start;
    }

    // If this was the last property and there is no trailing comma, remove the preceding comma too.
    if !has_trailing_comma && idx > 0 {
        let prev_val_end = props[idx - 1].1.val_end;
        let comma_pos = skip_ws_and_comments(s, prev_val_end);
        if b.get(comma_pos).copied() == Some(b',') {
            let mut out = String::with_capacity(s.len());
            out.push_str(&s[..comma_pos]);
            out.push_str(&s[comma_pos + 1..cut_start]);
            // Trim trailing newline after cut_end if present
            if b.get(cut_end).copied() == Some(b'\r') {
                cut_end += 1;
            }
            if b.get(cut_end).copied() == Some(b'\n') {
                cut_end += 1;
            }
            out.push_str(&s[cut_end..]);
            return out;
        }
    }

    // Consume trailing horizontal whitespace and single newline if we cut from line_start.
    if cut_start == line_start {
        while cut_end < b.len() && (b[cut_end] == b' ' || b[cut_end] == b'\t') {
            cut_end += 1;
        }
        if cut_end < b.len() && b[cut_end] == b'\r' {
            cut_end += 1;
        }
        if cut_end < b.len() && b[cut_end] == b'\n' {
            cut_end += 1;
        }
    }

    let mut out = String::with_capacity(s.len());
    out.push_str(&s[..cut_start]);
    out.push_str(&s[cut_end..]);
    out
}

/// Patches `root_key.waystone` inside a JSON or JSONC file while preserving existing comments,
/// key ordering, and indentation. Pass `entry = None` to remove all case-insensitive `waystone`
/// entries under `root_key`.
pub fn patch_jsonc_server_entry(
    raw: &str,
    root_key: &str,
    entry: Option<&Value>,
) -> Result<String> {
    let has_bom = raw.starts_with('\u{feff}');
    let body = raw.trim_start_matches('\u{feff}');
    let nl = if body.contains("\r\n") { "\r\n" } else { "\n" };

    if body.trim().is_empty() {
        let Some(val) = entry else {
            return Ok(raw.to_string());
        };
        let mut root = serde_json::Map::new();
        let mut servers = serde_json::Map::new();
        servers.insert("waystone".to_string(), val.clone());
        root.insert(root_key.to_string(), Value::Object(servers));
        let rendered = format!(
            "{}{nl}",
            serde_json::to_string_pretty(&Value::Object(root))?
        );
        return Ok(if has_bom {
            format!("\u{feff}{rendered}")
        } else {
            rendered
        });
    }

    // Validate existing JSONC first so malformed files fail cleanly.
    let parsed = parse_jsonc(body)?;
    if !parsed.is_object() {
        anyhow::bail!("Top-level JSON/JSONC value must be an object");
    }

    let mut current = body.to_string();
    let root_open = skip_ws_and_comments(&current, 0);
    if root_open >= current.len() {
        // Comment-only JSONC file (e.g. `// Zed settings\n`) has no `{ ... }` yet.
        let Some(val) = entry else {
            return Ok(raw.to_string());
        };
        let mut root = serde_json::Map::new();
        let mut servers = serde_json::Map::new();
        servers.insert("waystone".to_string(), val.clone());
        root.insert(root_key.to_string(), Value::Object(servers));
        let obj_str = serde_json::to_string_pretty(&Value::Object(root))?;
        let trimmed_comments = current.trim_end_matches(['\r', '\n']);
        let rendered = format!("{trimmed_comments}{nl}{obj_str}{nl}");
        let _ = parse_jsonc(&rendered)?;
        return Ok(if has_bom {
            format!("\u{feff}{rendered}")
        } else {
            rendered
        });
    }
    let (top_props, top_close) =
        scan_object_properties(&current, root_open).context("Could not scan top-level JSONC object")?;

    let Some((_, root_prop)) = top_props.iter().find(|(k, _)| k == root_key) else {
        let Some(val) = entry else {
            return Ok(raw.to_string());
        };
        let mut servers = serde_json::Map::new();
        servers.insert("waystone".to_string(), val.clone());
        current = insert_property_into_object(
            &current,
            root_open,
            top_close,
            &top_props,
            root_key,
            &Value::Object(servers),
            nl,
        );
        if !current.ends_with('\n') {
            current.push_str(nl);
        }
        let _ = parse_jsonc(&current)?;
        return Ok(if has_bom {
            format!("\u{feff}{current}")
        } else {
            current
        });
    };

    if current.as_bytes().get(root_prop.val_start).copied() != Some(b'{') {
        anyhow::bail!("`{root_key}` is not a JSON object");
    }

    // Remove any stale/duplicate case-insensitive `waystone` keys first when disconnecting,
    // or remove extra duplicates when connecting.
    if entry.is_none() {
        let mut removed_any = false;
        loop {
            let root_open_now = skip_ws_and_comments(&current, 0);
            let (top_now, _) = scan_object_properties(&current, root_open_now)
                .context("Could not re-scan top-level JSONC object")?;
            let Some((_, rp)) = top_now.iter().find(|(k, _)| k == root_key) else {
                break;
            };
            let (srv_props, _) = scan_object_properties(&current, rp.val_start)
                .context("Could not scan server map JSONC object")?;
            if let Some(idx) = srv_props
                .iter()
                .position(|(k, _)| k.eq_ignore_ascii_case("waystone"))
            {
                current = remove_property_from_object(&current, &srv_props, idx);
                removed_any = true;
            } else {
                break;
            }
        }
        if !removed_any {
            return Ok(raw.to_string());
        }
    } else if let Some(val) = entry {
        let srv_open = root_prop.val_start;
        let (srv_props, srv_close) = scan_object_properties(&current, srv_open)
            .context("Could not scan server map JSONC object")?;
        if let Some((_, existing_ws)) = srv_props
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("waystone"))
        {
            let indent = detect_line_indent(&current, existing_ws.key_start);
            let formatted_val = format_indented_json(val, &indent, nl);
            let mut updated = String::with_capacity(current.len() + formatted_val.len());
            updated.push_str(&current[..existing_ws.key_start]);
            updated.push_str("\"waystone\": ");
            updated.push_str(&formatted_val);
            updated.push_str(&current[existing_ws.val_end..]);
            current = updated;

            // Remove any extra duplicate case-insensitive `waystone` keys left behind.
            loop {
                let root_open_now = skip_ws_and_comments(&current, 0);
                let (top_now, _) = scan_object_properties(&current, root_open_now)
                    .context("Could not re-scan top-level JSONC object")?;
                let Some((_, rp)) = top_now.iter().find(|(k, _)| k == root_key) else {
                    break;
                };
                let (srv_now, _) = scan_object_properties(&current, rp.val_start)
                    .context("Could not scan server map JSONC object")?;
                let matches: Vec<usize> = srv_now
                    .iter()
                    .enumerate()
                    .filter(|(_, (k, _))| k.eq_ignore_ascii_case("waystone"))
                    .map(|(i, _)| i)
                    .collect();
                if matches.len() > 1 {
                    current = remove_property_from_object(&current, &srv_now, matches[1]);
                } else {
                    break;
                }
            }
        } else {
            current = insert_property_into_object(
                &current,
                srv_open,
                srv_close,
                &srv_props,
                "waystone",
                val,
                nl,
            );
        }
    }

    // Sanity check that the patched output is valid JSONC.
    let _ = parse_jsonc(&current)?;
    if !current.ends_with('\n') {
        current.push_str(nl);
    }
    Ok(if has_bom {
        format!("\u{feff}{current}")
    } else {
        current
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn jsonc_preserves_comments_and_trailing_commas() {
        let raw = r#"{
  // Zed user settings
  "theme": "One Dark",
  "context_servers": {
    /* keep this comment */
    "other": {
      "command": { "path": "npx", "args": ["foo"] },
    },
  },
}
"#;
        let entry = json!({ "url": "http://127.0.0.1:41900/mcp" });
        let patched = patch_jsonc_server_entry(raw, "context_servers", Some(&entry)).unwrap();
        assert!(patched.contains("// Zed user settings"));
        assert!(patched.contains("/* keep this comment */"));
        let parsed = parse_jsonc(&patched).unwrap();
        assert_eq!(
            parsed["context_servers"]["waystone"]["url"],
            "http://127.0.0.1:41900/mcp"
        );
        assert_eq!(
            parsed["context_servers"]["other"]["command"]["path"],
            "npx"
        );

        let removed = patch_jsonc_server_entry(&patched, "context_servers", None).unwrap();
        assert!(removed.contains("// Zed user settings"));
        assert!(removed.contains("/* keep this comment */"));
        let parsed_removed = parse_jsonc(&removed).unwrap();
        assert!(parsed_removed["context_servers"].get("waystone").is_none());
        assert_eq!(
            parsed_removed["context_servers"]["other"]["command"]["path"],
            "npx"
        );
    }

    #[test]
    fn jsonc_handles_comment_only_files_and_deduplicates_waystone_keys_on_connect() {
        let entry = json!({ "url": "http://127.0.0.1:41900/mcp" });

        // Comment-only JSONC file on disconnect -> untouched
        let comment_only = "// Zed settings\n";
        assert_eq!(
            patch_jsonc_server_entry(comment_only, "context_servers", None).unwrap(),
            comment_only
        );

        // Comment-only JSONC file on connect -> preserves comment and writes object
        let connected =
            patch_jsonc_server_entry(comment_only, "context_servers", Some(&entry)).unwrap();
        assert!(connected.contains("// Zed settings"));
        let parsed = parse_jsonc(&connected).unwrap();
        assert_eq!(
            parsed["context_servers"]["waystone"]["url"],
            "http://127.0.0.1:41900/mcp"
        );

        // Duplicate case-insensitive keys (`Waystone` + `WAYSTONE`) -> deduplicated to single `waystone`
        let dup_raw = r#"{
  "mcpServers": {
    "Waystone": { "url": "http://127.0.0.1:11111/mcp" },
    "other": { "url": "http://example.com" },
    "WAYSTONE": { "url": "http://127.0.0.1:22222/mcp" }
  }
}
"#;
        let deduped = patch_jsonc_server_entry(dup_raw, "mcpServers", Some(&entry)).unwrap();
        let lower_count = deduped.to_ascii_lowercase().matches("\"waystone\"").count();
        assert_eq!(lower_count, 1, "Expected exactly 1 waystone key, got:\n{deduped}");
        let parsed_dedup = parse_jsonc(&deduped).unwrap();
        assert_eq!(
            parsed_dedup["mcpServers"]["waystone"]["url"],
            "http://127.0.0.1:41900/mcp"
        );
        assert_eq!(parsed_dedup["mcpServers"]["other"]["url"], "http://example.com");
    }
}
