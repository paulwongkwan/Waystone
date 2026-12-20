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

/// Patches `root_key.waystone` inside a YAML config file while preserving comments and formatting
/// for unrelated keys. Pass `transport_and_target = None` to remove `waystone`.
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

    // Validate existing YAML first.
    let val: serde_yaml::Value =
        serde_yaml::from_str(body).context("Invalid YAML in agent config")?;
    if !val.is_mapping() {
        anyhow::bail!("Top-level YAML value must be a mapping");
    }

    let mut lines: Vec<String> = body.lines().map(str::to_string).collect();
    let root_prefix = format!("{root_key}:");

    // Locate top-level `root_key:` line.
    let root_idx = lines.iter().position(|line| {
        if is_blank_or_comment(line) || leading_spaces(line) != 0 {
            return false;
        }
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix(&root_prefix) {
            rest.is_empty()
                || rest.starts_with(' ')
                || rest.starts_with('\t')
                || rest.starts_with('#')
        } else {
            false
        }
    });

    let Some(r_idx) = root_idx else {
        let Some((exe_path, port, transport)) = target else {
            return Ok(raw.to_string());
        };
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push(format!("{root_key}:"));
        lines.extend(render_yaml_waystone_block(
            "  ",
            "    ",
            exe_path,
            port,
            transport,
            nl,
        ));
        let rendered = format!("{}{nl}", lines.join(nl));
        let _: serde_yaml::Value = serde_yaml::from_str(&rendered)?;
        return Ok(if has_bom {
            format!("\u{feff}{rendered}")
        } else {
            rendered
        });
    };

    // Determine end of `root_key:` section (exclusive).
    let mut r_end = r_idx + 1;
    while r_end < lines.len() {
        let line = &lines[r_end];
        if !is_blank_or_comment(line) && leading_spaces(line) == 0 {
            break;
        }
        r_end += 1;
    }

    // Handle inline `mcp_servers: {}` or `mcp_servers: null` on the `root_key:` line.
    let after_colon = lines[r_idx]
        .trim_start()
        .strip_prefix(&root_prefix)
        .unwrap_or("")
        .trim();
    let inline_empty = after_colon == "{}" || after_colon == "null" || after_colon == "~";
    if inline_empty {
        let Some((exe_path, port, transport)) = target else {
            return Ok(raw.to_string());
        };
        lines[r_idx] = format!("{root_key}:");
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

    // Detect child indentation inside `root_key:`.
    let child_indent_len = (r_idx + 1..r_end)
        .find_map(|i| {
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

    // Find all case-insensitive `waystone:` sub-blocks under `root_key:`.
    let mut removed_any = false;
    let mut first_ws_idx: Option<usize> = None;
    loop {
        let mut found_range: Option<(usize, usize)> = None;
        let mut i = r_idx + 1;
        while i < r_end && i < lines.len() {
            let l = &lines[i];
            if !is_blank_or_comment(l) && leading_spaces(l) == child_indent_len {
                let t = l.trim_start();
                if let Some((k, _)) = t.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("waystone") {
                        let start = i;
                        let mut end = i + 1;
                        while end < r_end && end < lines.len() {
                            let nl_line = &lines[end];
                            if !is_blank_or_comment(nl_line)
                                && leading_spaces(nl_line) <= child_indent_len
                            {
                                break;
                            }
                            end += 1;
                        }
                        // Don't swallow trailing blank lines at the end of a block.
                        while end > start + 1 && lines[end - 1].trim().is_empty() {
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
            while pos > r_idx + 1 && lines[pos - 1].trim().is_empty() {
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
}
