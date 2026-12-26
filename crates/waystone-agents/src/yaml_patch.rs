use anyhow::{Context, Result};
use std::path::Path;
use waystone_core::AgentTransport;

/// Renders the `waystone:` YAML sub-block under `mcp_servers:` with 4-space indentation.
fn render_yaml_waystone_block(
    indent: &str,
    child_indent: &str,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
    nl: &str,
) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!("{indent}waystone:"));
    match transport {
        AgentTransport::Http => {
            let url = format!("http://127.0.0.1:{port}/mcp");
            let url_yaml = serde_yaml::to_string(&url)
                .unwrap_or_else(|_| format!("\"{url}\""))
                .trim()
                .to_string();
            lines.push(format!("{child_indent}url: {url_yaml}"));
            lines.push(format!("{child_indent}enabled: true"));
        }
        AgentTransport::Stdio => {
            let exe = exe_path.to_string_lossy().into_owned();
            let exe_yaml = serde_yaml::to_string(&exe)
                .unwrap_or_else(|_| format!("\"{exe}\""))
                .trim()
                .to_string();
            lines.push(format!("{child_indent}command: {exe_yaml}"));
            lines.push(format!("{child_indent}args:"));
            lines.push(format!("{child_indent}  - stdio"));
            lines.push(format!("{child_indent}enabled: true"));
        }
    }
    let _ = nl;
    lines
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn is_blank_or_comment(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

fn is_yaml_doc_end(line: &str) -> bool {
    if leading_spaces(line) != 0 {
        return false;
    }
    let t = line.trim_start();
    t == "..." || t.starts_with("... ") || t.starts_with("...\t") || t.starts_with("...#")
}

/// Strips an inline `# ...` YAML comment outside single or double quotes.
fn strip_yaml_inline_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_double = true,
            b'\'' => in_single = true,
            b'#' if i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t' => {
                return &s[..i];
            }
            _ => {}
        }
        i += 1;
    }
    s
}

/// Parses a YAML mapping key at the start of a trimmed line, supporting unquoted,
/// single-quoted, and double-quoted keys. Returns `(unquoted_key, rest_after_colon)`.
fn parse_yaml_mapping_key(trimmed: &str) -> Option<(String, &str)> {
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == b'"' {
        let mut i = 1;
        let mut out = String::new();
        let mut escaped = false;
        while i < trimmed.len() {
            let ch = trimmed[i..].chars().next()?;
            i += ch.len_utf8();
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                let after = &trimmed[i..];
                let after_ws = after.trim_start_matches([' ', '\t']);
                let rest = after_ws.strip_prefix(':')?;
                if rest.is_empty()
                    || rest.starts_with(' ')
                    || rest.starts_with('\t')
                    || rest.starts_with('#')
                {
                    return Some((out, rest));
                }
                return None;
            } else {
                out.push(ch);
            }
        }
        return None;
    }
    if bytes[0] == b'\'' {
        let mut i = 1;
        let mut out = String::new();
        while i < trimmed.len() {
            let ch = trimmed[i..].chars().next()?;
            i += ch.len_utf8();
            if ch == '\'' {
                if trimmed[i..].starts_with('\'') {
                    out.push('\'');
                    i += 1;
                    continue;
                }
                let after = &trimmed[i..];
                let after_ws = after.trim_start_matches([' ', '\t']);
                let rest = after_ws.strip_prefix(':')?;
                if rest.is_empty()
                    || rest.starts_with(' ')
                    || rest.starts_with('\t')
                    || rest.starts_with('#')
                {
                    return Some((out, rest));
                }
                return None;
            }
            out.push(ch);
        }
        return None;
    }
    for (idx, b) in bytes.iter().enumerate() {
        if *b == b':' {
            let rest = &trimmed[idx + 1..];
            if rest.is_empty()
                || rest.starts_with(' ')
                || rest.starts_with('\t')
                || rest.starts_with('#')
            {
                let key = trimmed[..idx].trim();
                if !key.is_empty() {
                    return Some((key.to_string(), rest));
                }
            }
        }
    }
    None
}

/// Returns `Some(explicit_indent)` if `line` opens a YAML block scalar (`|` or `>`).
fn starts_block_scalar(line: &str) -> Option<Option<usize>> {
    let trimmed = line.trim_start();
    let rest = if let Some((_, r)) = parse_yaml_mapping_key(trimmed) {
        r
    } else {
        trimmed.strip_prefix("- ")?
    };
    let val = strip_yaml_inline_comment(rest).trim();
    let after_indicator = val.strip_prefix('|').or_else(|| val.strip_prefix('>'))?;
    let mut seen_chomp = false;
    let mut explicit_indent: Option<usize> = None;
    for ch in after_indicator.chars() {
        match ch {
            '+' | '-' if !seen_chomp => seen_chomp = true,
            '1'..='9' if explicit_indent.is_none() => {
                explicit_indent = Some((ch as u8 - b'0') as usize);
            }
            _ => return None,
        }
    }
    Some(explicit_indent)
}

/// Computes a boolean mask where `mask[i] == true` means `lines[i]` is body content inside a
/// YAML multiline block scalar (`|` / `>`) and must not be parsed as YAML keys/markers.
fn compute_block_scalar_mask(lines: &[String]) -> Vec<bool> {
    let mut mask = vec![false; lines.len()];
    let mut active: Option<(usize, Option<usize>)> = None;
    for (i, line) in lines.iter().enumerate() {
        if let Some((parent_indent, content_indent)) = active {
            if line.trim().is_empty() {
                mask[i] = true;
                continue;
            }
            let ind = leading_spaces(line);
            match content_indent {
                Some(min_ind) if ind >= min_ind => {
                    mask[i] = true;
                    continue;
                }
                None if ind > parent_indent => {
                    active = Some((parent_indent, Some(ind)));
                    mask[i] = true;
                    continue;
                }
                _ => {
                    active = None;
                }
            }
        }
        if !is_blank_or_comment(line) {
            if let Some(explicit_d) = starts_block_scalar(line) {
                let parent_indent = leading_spaces(line);
                active = Some((parent_indent, explicit_d.map(|d| parent_indent + d)));
            }
        }
    }
    mask
}

/// Patches `root_key.waystone` inside a YAML config file while preserving comments and formatting
/// for unrelated keys. Pass `target = None` to remove `waystone`.
pub fn patch_yaml_server_entry(
    raw: &str,
    root_key: &str,
    target: Option<(&Path, u16, AgentTransport)>,
) -> Result<String> {
    let has_bom = raw.starts_with('\u{feff}');
    let body = raw.trim_start_matches('\u{feff}');
    let nl = if body.contains("\r\n") { "\r\n" } else { "\n" };

    if body.trim().is_empty() {
        let Some((exe_path, port, transport)) = target else {
            return Ok(raw.to_string());
        };
        let mut lines = vec![format!("{root_key}:")];
        lines.extend(render_yaml_waystone_block(
            "  ",
            "    ",
            exe_path,
            port,
            transport,
            nl,
        ));
        let rendered = format!("{}{nl}", lines.join(nl));
        return Ok(if has_bom {
            format!("\u{feff}{rendered}")
        } else {
            rendered
        });
    }

    // Validate existing YAML first. Comment-only / empty documents parse as `Value::Null`.
    let val: serde_yaml::Value =
        serde_yaml::from_str(body).context("Invalid YAML in agent config")?;
    if !val.is_mapping() && !val.is_null() {
        anyhow::bail!("Top-level YAML value must be a mapping");
    }

    if let Some(root_val) = val
        .as_mapping()
        .and_then(|m| m.get(serde_yaml::Value::String(root_key.to_string())))
    {
        if !root_val.is_mapping() && !root_val.is_null() {
            anyhow::bail!("`{root_key}` is not a YAML mapping");
        }
    }

    let mut lines: Vec<String> = body.lines().map(str::to_string).collect();
    let block_mask = compute_block_scalar_mask(&lines);

    // Locate top-level `root_key:` line outside block scalars.
    let root_idx = lines.iter().enumerate().position(|(i, line)| {
        if block_mask[i] || is_blank_or_comment(line) || leading_spaces(line) != 0 {
            return false;
        }
        parse_yaml_mapping_key(line.trim_start()).is_some_and(|(k, _)| k == root_key)
    });

    let Some(r_idx) = root_idx else {
        let Some((exe_path, port, transport)) = target else {
            return Ok(raw.to_string());
        };
        // Insert before any trailing `...` document end marker so the output remains a single YAML document.
        let doc_end_idx = lines
            .iter()
            .enumerate()
            .position(|(i, line)| !block_mask[i] && is_yaml_doc_end(line));
        let insert_at = doc_end_idx.unwrap_or(lines.len());
        let mut to_insert = Vec::new();
        if insert_at > 0 && !lines[insert_at - 1].trim().is_empty() {
            to_insert.push(String::new());
        }
        to_insert.push(format!("{root_key}:"));
        to_insert.extend(render_yaml_waystone_block(
            "  ",
            "    ",
            exe_path,
            port,
            transport,
            nl,
        ));
        for (offset, b_line) in to_insert.into_iter().enumerate() {
            lines.insert(insert_at + offset, b_line);
        }
        let rendered = format!("{}{nl}", lines.join(nl));
        let _: serde_yaml::Value = serde_yaml::from_str(&rendered)?;
        return Ok(if has_bom {
            format!("\u{feff}{rendered}")
        } else {
            rendered
        });
    };

    // Determine end of `root_key:` section (exclusive), skipping block scalar bodies.
    let mut r_end = r_idx + 1;
    while r_end < lines.len() {
        let line = &lines[r_end];
        if !block_mask[r_end] && !is_blank_or_comment(line) && leading_spaces(line) == 0 {
            break;
        }
        r_end += 1;
    }

    // Inspect inline value on the `root_key:` line (stripping trailing `# comment`).
    let rest_after_colon = parse_yaml_mapping_key(lines[r_idx].trim_start())
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let stripped_rest = strip_yaml_inline_comment(rest_after_colon);
    let after_colon_val = stripped_rest.trim();
    let inline_comment = rest_after_colon[stripped_rest.len()..].trim();

    let inline_empty = after_colon_val == "{}" || after_colon_val == "null" || after_colon_val == "~";
    if inline_empty {
        let Some((exe_path, port, transport)) = target else {
            return Ok(raw.to_string());
        };
        lines[r_idx] = if inline_comment.is_empty() {
            format!("{root_key}:")
        } else {
            format!("{root_key}: {inline_comment}")
        };
        let block = render_yaml_waystone_block("  ", "    ", exe_path, port, transport, nl);
        for (offset, b_line) in block.into_iter().enumerate() {
            lines.insert(r_idx + 1 + offset, b_line);
        }
        let rendered = format!("{}{nl}", lines.join(nl));
        let _: serde_yaml::Value = serde_yaml::from_str(&rendered)?;
        return Ok(if has_bom {
            format!("\u{feff}{rendered}")
        } else {
            rendered
        });
    }

    // Handle non-empty inline flow mapping `mcp_servers: { ... }` (single or multi-line).
    if after_colon_val.starts_with('{') {
        let mut map = val
            .as_mapping()
            .and_then(|m| m.get(serde_yaml::Value::String(root_key.to_string())))
            .and_then(|v| v.as_mapping())
            .cloned()
            .unwrap_or_default();
        let had_ws = map.keys().any(|k| {
            k.as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("waystone"))
        });
        if target.is_none() && !had_ws {
            return Ok(raw.to_string());
        }
        map.retain(|k, _| {
            !k.as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("waystone"))
        });
        let mut replacement = Vec::new();
        if map.is_empty() && target.is_none() {
            replacement.push(format!("{root_key}: {{}}"));
        } else {
            replacement.push(format!("{root_key}:"));
            if !map.is_empty() {
                let serialized = serde_yaml::to_string(&serde_yaml::Value::Mapping(map))?;
                for s_line in serialized.trim_start_matches("---\n").lines() {
                    if !s_line.trim().is_empty() {
                        replacement.push(format!("  {s_line}"));
                    }
                }
            }
            if let Some((exe_path, port, transport)) = target {
                replacement.extend(render_yaml_waystone_block(
                    "  ",
                    "    ",
                    exe_path,
                    port,
                    transport,
                    nl,
                ));
            }
        }
        let mut replace_end = r_end;
        while replace_end > r_idx + 1 && is_blank_or_comment(&lines[replace_end - 1]) {
            replace_end -= 1;
        }
        lines.splice(r_idx..replace_end, replacement);
        let rendered = format!("{}{nl}", lines.join(nl));
        let _: serde_yaml::Value =
            serde_yaml::from_str(&rendered).context("Patched YAML failed validation")?;
        return Ok(if has_bom {
            format!("\u{feff}{rendered}")
        } else {
            rendered
        });
    }

    // Detect child indentation inside `root_key:`.
    let child_indent_len = (r_idx + 1..r_end)
        .find_map(|i| {
            if block_mask[i] {
                return None;
            }
            let l = &lines[i];
            if is_blank_or_comment(l) {
                None
            } else {
                let sp = leading_spaces(l);
                (sp > 0).then_some(sp)
            }
        })
        .unwrap_or(2);
    let indent_str = " ".repeat(child_indent_len);
    let sub_indent_str = " ".repeat(child_indent_len + 2);

    // Find and remove all case-insensitive `waystone:` (unquoted or quoted) sub-blocks under `root_key:`,
    // ignoring any `waystone:` text inside multiline block scalars and preserving comments above siblings.
    let mut removed_any = false;
    let mut first_ws_idx: Option<usize> = None;
    loop {
        let mask_now = compute_block_scalar_mask(&lines);
        let mut found_range: Option<(usize, usize)> = None;
        let mut i = r_idx + 1;
        while i < r_end && i < lines.len() {
            let l = &lines[i];
            if !mask_now[i] && !is_blank_or_comment(l) && leading_spaces(l) == child_indent_len {
                if let Some((k, _)) = parse_yaml_mapping_key(l.trim_start()) {
                    if k.eq_ignore_ascii_case("waystone") {
                        let start = i;
                        let mut end = i + 1;
                        while end < r_end && end < lines.len() {
                            let nl_line = &lines[end];
                            if !mask_now[end]
                                && !is_blank_or_comment(nl_line)
                                && leading_spaces(nl_line) <= child_indent_len
                            {
                                break;
                            }
                            end += 1;
                        }
                        // Preserve trailing blank lines AND user comment lines placed above the
                        // next sibling server or top-level key.
                        while end > start + 1
                            && !mask_now[end - 1]
                            && is_blank_or_comment(&lines[end - 1])
                        {
                            end -= 1;
                        }
                        found_range = Some((start, end));
                        break;
                    }
                }
            }
            i += 1;
        }

        if let Some((start, end)) = found_range {
            if first_ws_idx.is_none() {
                first_ws_idx = Some(start);
            }
            lines.drain(start..end);
            r_end -= end - start;
            removed_any = true;
        } else {
            break;
        }
    }

    if let Some((exe_path, port, transport)) = target {
        let block = render_yaml_waystone_block(
            &indent_str,
            &sub_indent_str,
            exe_path,
            port,
            transport,
            nl,
        );
        let insert_at = first_ws_idx.unwrap_or_else(|| {
            let mut pos = r_end;
            while pos > r_idx + 1 && is_blank_or_comment(&lines[pos - 1]) {
                pos -= 1;
            }
            pos
        });
        for (offset, b_line) in block.into_iter().enumerate() {
            lines.insert(insert_at + offset, b_line);
        }
    } else if !removed_any {
        return Ok(raw.to_string());
    }

    let rendered = format!("{}{nl}", lines.join(nl));
    let _: serde_yaml::Value =
        serde_yaml::from_str(&rendered).context("Patched YAML failed validation")?;
    Ok(if has_bom {
        format!("\u{feff}{rendered}")
    } else {
        rendered
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_patch_preserves_comments_and_siblings() {
        let raw = "\
# Hermes configuration
model: gpt-5
mcp_servers:
  # Keep user server
  github:
    command: npx
    args:
      - -y
      - '@modelcontextprotocol/server-github'
";
        let patched =
            patch_yaml_server_entry(raw, "mcp_servers", Some((Path::new("waystone"), 41900, AgentTransport::Http)))
                .unwrap();
        assert!(patched.contains("# Hermes configuration"));
        assert!(patched.contains("# Keep user server"));
        assert!(patched.contains("url: http://127.0.0.1:41900/mcp"));

        let removed = patch_yaml_server_entry(&patched, "mcp_servers", None).unwrap();
        assert!(removed.contains("# Hermes configuration"));
        assert!(removed.contains("# Keep user server"));
        assert!(!removed.contains("waystone:"));
    }

    #[test]
    fn yaml_patch_preserves_comments_above_next_sibling_and_ignores_block_scalars() {
        let raw = "\
mcp_servers:
  waystone:
    url: http://127.0.0.1:18964/mcp
    enabled: true
  # Important comment above github
  github:
    prompt: |
      waystone:
        this_is_literal_text: true
    command: npx
# Top-level comment above next key
theme: dark
";
        let removed = patch_yaml_server_entry(raw, "mcp_servers", None).unwrap();
        assert!(
            removed.contains("# Important comment above github"),
            "Comment above sibling server must be preserved:\n{removed}"
        );
        assert!(
            removed.contains("# Top-level comment above next key"),
            "Comment above next top-level key must be preserved:\n{removed}"
        );
        assert!(
            removed.contains("this_is_literal_text: true"),
            "Block scalar containing `waystone:` must remain untouched:\n{removed}"
        );
        let parsed: serde_yaml::Value = serde_yaml::from_str(&removed).unwrap();
        assert!(parsed["mcp_servers"].get("waystone").is_none());
        assert_eq!(parsed["mcp_servers"]["github"]["command"], "npx");
    }

    #[test]
    fn yaml_patch_handles_comment_only_inline_comment_quoted_keys_flow_and_doc_end() {
        // 1. Comment-only YAML (`Value::Null`)
        let comment_only = "# Hermes empty config\n";
        assert_eq!(
            patch_yaml_server_entry(comment_only, "mcp_servers", None).unwrap(),
            comment_only
        );
        let connected = patch_yaml_server_entry(
            comment_only,
            "mcp_servers",
            Some((Path::new("waystone"), 41900, AgentTransport::Http)),
        )
        .unwrap();
        assert!(connected.contains("# Hermes empty config"));
        let parsed: serde_yaml::Value = serde_yaml::from_str(&connected).unwrap();
        assert_eq!(
            parsed["mcp_servers"]["waystone"]["url"],
            "http://127.0.0.1:41900/mcp"
        );

        // 2. `mcp_servers: {} # comment`
        let inline_empty_comment = "model: gpt-5\nmcp_servers: {} # user note\n";
        let patched_ie = patch_yaml_server_entry(
            inline_empty_comment,
            "mcp_servers",
            Some((Path::new("waystone"), 41900, AgentTransport::Http)),
        )
        .unwrap();
        assert!(patched_ie.contains("# user note"));
        let parsed_ie: serde_yaml::Value = serde_yaml::from_str(&patched_ie).unwrap();
        assert_eq!(
            parsed_ie["mcp_servers"]["waystone"]["url"],
            "http://127.0.0.1:41900/mcp"
        );

        // 3. Quoted `"waystone":` and `'Waystone':` keys
        let quoted_raw = "mcp_servers:\n  \"waystone\":\n    url: http://127.0.0.1:11111/mcp\n  'Waystone':\n    url: http://127.0.0.1:22222/mcp\n  other:\n    command: npx\n";
        let removed_q = patch_yaml_server_entry(quoted_raw, "mcp_servers", None).unwrap();
        let parsed_q: serde_yaml::Value = serde_yaml::from_str(&removed_q).unwrap();
        assert!(parsed_q["mcp_servers"].get("waystone").is_none());
        assert!(parsed_q["mcp_servers"].get("Waystone").is_none());
        assert_eq!(parsed_q["mcp_servers"]["other"]["command"], "npx");

        // 4. Flow mapping `mcp_servers: { github: { command: npx }, waystone: { url: "http://old" } }`
        let flow_raw =
            "mcp_servers: { github: { command: npx }, waystone: { url: \"http://old\" } }\n";
        let patched_flow = patch_yaml_server_entry(
            flow_raw,
            "mcp_servers",
            Some((Path::new("waystone"), 41900, AgentTransport::Http)),
        )
        .unwrap();
        let parsed_flow: serde_yaml::Value = serde_yaml::from_str(&patched_flow).unwrap();
        assert_eq!(
            parsed_flow["mcp_servers"]["waystone"]["url"],
            "http://127.0.0.1:41900/mcp"
        );
        assert_eq!(parsed_flow["mcp_servers"]["github"]["command"], "npx");

        // 5. Trailing `...` document end marker
        let doc_end_raw = "---\nmodel: gpt-5\n...\n";
        let patched_end = patch_yaml_server_entry(
            doc_end_raw,
            "mcp_servers",
            Some((Path::new("waystone"), 41900, AgentTransport::Http)),
        )
        .unwrap();
        let parsed_end: serde_yaml::Value = serde_yaml::from_str(&patched_end).unwrap();
        assert_eq!(parsed_end["model"], "gpt-5");
        assert_eq!(
            parsed_end["mcp_servers"]["waystone"]["url"],
            "http://127.0.0.1:41900/mcp"
        );
    }
}
