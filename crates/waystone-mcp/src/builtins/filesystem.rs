use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use waystone_core::{default_allowed_dirs, PluginUserConfig};

use crate::protocol::{McpCallToolResult, McpToolDef};

pub fn tools() -> Vec<McpToolDef> {
    vec![
        McpToolDef {
            name: "read_file".into(),
            description: Some("Read a UTF-8 text file within permitted Windows directories, optionally sliced by line range.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute or allowed relative file path" },
                    "start_line": { "type": "integer", "minimum": 1, "description": "1-based start line" },
                    "max_lines": { "type": "integer", "minimum": 1, "maximum": 1000, "description": "Maximum lines to return (default 300)" }
                },
                "required": ["path"]
            }),
        },
        McpToolDef {
            name: "list_directory".into(),
            description: Some("List files and subdirectories inside a permitted directory.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory path (defaults to first allowed directory)" }
                }
            }),
        },
        McpToolDef {
            name: "search_files".into(),
            description: Some("Recursively search for file names matching a substring or glob suffix within a permitted directory.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Root directory to search" },
                    "pattern": { "type": "string", "description": "Case-insensitive filename substring or suffix (e.g. .rs, Cargo.toml)" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max hits (default 50)" }
                },
                "required": ["pattern"]
            }),
        },
        McpToolDef {
            name: "file_info".into(),
            description: Some("Return file size, type, and modified timestamp for a permitted path.".into()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" }
                },
                "required": ["path"]
            }),
        },
    ]
}

fn resolve_allowed_roots(cfg: &PluginUserConfig) -> Vec<PathBuf> {
    let raw = if cfg.allowed_dirs.is_empty() {
        default_allowed_dirs()
    } else {
        cfg.allowed_dirs.clone()
    };
    raw.into_iter()
        .filter_map(|p| std::fs::canonicalize(&p).ok().or_else(|| Some(PathBuf::from(p))))
        .collect()
}

fn is_sensitive_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().replace('\\', "/").to_lowercase();
    lower.contains("/.ssh")
        || lower.contains("/.aws")
        || lower.contains("/.kube")
        || lower.contains("/windows/system32")
        || lower.contains("/library/keychains")
        || lower.contains("/private/etc/sudoers")
        || lower.contains("/etc/shadow")
}

fn validate_path(raw: &str, cfg: &PluginUserConfig) -> Result<PathBuf> {
    let roots = resolve_allowed_roots(cfg);
    let candidate = PathBuf::from(raw);
    let target = if candidate.is_absolute() {
        std::fs::canonicalize(&candidate)
            .with_context(|| format!("Path not found: {}", candidate.display()))?
    } else {
        let mut found = None;
        for r in &roots {
            let joined = r.join(&candidate);
            if joined.exists() {
                found = std::fs::canonicalize(&joined).ok();
                break;
            }
        }
        found.with_context(|| format!("Relative path `{raw}` not found in allowed directories"))?
    };

    if is_sensitive_path(&target) {
        anyhow::bail!("Access blocked for sensitive system/credential directory");
    }

    let allowed = roots.iter().any(|r| target.starts_with(r));
    if !allowed {
        anyhow::bail!(
            "Path `{}` is outside allowed filesystem roots. Add it in Waystone plugin settings.",
            target.display()
        );
    }
    Ok(target)
}

pub fn call(tool_name: &str, args: Value, cfg: &PluginUserConfig) -> Result<McpCallToolResult> {
    match tool_name {
        "read_file" => {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path`")?;
            let target = match validate_path(path, cfg) {
                Ok(p) => p,
                Err(e) => return Ok(McpCallToolResult::error(e.to_string())),
            };
            let start = args.get("start_line").and_then(|v| v.as_u64()).unwrap_or(1).max(1) as usize;
            let max_lines = args
                .get("max_lines")
                .and_then(|v| v.as_u64())
                .unwrap_or(300)
                .clamp(1, 1000) as usize;

            let text = std::fs::read_to_string(&target)
                .with_context(|| format!("Failed to read UTF-8 file {}", target.display()))?;
            let lines: Vec<&str> = text.lines().collect();
            let total = lines.len();
            let slice_start = (start - 1).min(total);
            let slice_end = (slice_start + max_lines).min(total);
            let body = lines[slice_start..slice_end].join("\n");

            Ok(McpCallToolResult::json_text(&json!({
                "path": target.to_string_lossy(),
                "total_lines": total,
                "start_line": slice_start + 1,
                "end_line": slice_end,
                "content": body
            })))
        }
        "list_directory" => {
            let roots = resolve_allowed_roots(cfg);
            let raw_path = args
                .get("path")
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
                .or_else(|| roots.first().map(|p| p.to_string_lossy().into_owned()))
                .unwrap_or_else(|| ".".into());
            let target = match validate_path(&raw_path, cfg) {
                Ok(p) => p,
                Err(e) => return Ok(McpCallToolResult::error(e.to_string())),
            };
            let mut entries = Vec::new();
            for item in std::fs::read_dir(&target)? {
                let item = item?;
                let meta = item.metadata()?;
                entries.push(json!({
                    "name": item.file_name().to_string_lossy(),
                    "kind": if meta.is_dir() { "dir" } else { "file" },
                    "size_bytes": meta.len()
                }));
            }
            Ok(McpCallToolResult::json_text(&json!({
                "directory": target.to_string_lossy(),
                "entries": entries
            })))
        }
        "search_files" => {
            let roots = resolve_allowed_roots(cfg);
            let raw_path = args
                .get("path")
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
                .or_else(|| roots.first().map(|p| p.to_string_lossy().into_owned()))
                .unwrap_or_else(|| ".".into());
            let target = match validate_path(&raw_path, cfg) {
                Ok(p) => p,
                Err(e) => return Ok(McpCallToolResult::error(e.to_string())),
            };
            let pattern = args
                .get("pattern")
                .and_then(|v| v.as_str())
                .context("Missing `pattern`")?
                .trim_start_matches('*')
                .to_lowercase();
            let max_results = args
                .get("max_results")
                .and_then(|v| v.as_u64())
                .unwrap_or(50)
                .clamp(1, 200) as usize;

            let mut matches = Vec::new();
            walk_search(&target, &pattern, max_results, 0, &mut matches);
            Ok(McpCallToolResult::json_text(&json!({
                "root": target.to_string_lossy(),
                "matches": matches
            })))
        }
        "file_info" => {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path`")?;
            let target = match validate_path(path, cfg) {
                Ok(p) => p,
                Err(e) => return Ok(McpCallToolResult::error(e.to_string())),
            };
            let meta = std::fs::metadata(&target)?;
            let modified = meta
                .modified()
                .ok()
                .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
            Ok(McpCallToolResult::json_text(&json!({
                "path": target.to_string_lossy(),
                "is_dir": meta.is_dir(),
                "is_file": meta.is_file(),
                "size_bytes": meta.len(),
                "modified_at": modified
            })))
        }
        _ => Ok(McpCallToolResult::error(format!(
            "Unknown filesystem tool: {tool_name}"
        ))),
    }
}

fn walk_search(dir: &Path, pattern: &str, max: usize, depth: usize, out: &mut Vec<String>) {
    if out.len() >= max || depth > 8 || is_sensitive_path(dir) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= max {
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name == ".git" || name == "node_modules" || name == "target" {
            continue;
        }
        if name.contains(pattern) {
            out.push(path.to_string_lossy().into_owned());
        }
        if path.is_dir() {
            walk_search(&path, pattern, max, depth + 1, out);
        }
    }
}
