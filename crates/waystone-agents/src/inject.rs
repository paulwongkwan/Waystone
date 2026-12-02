use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::path::Path;
use toml_edit::{Array, DocumentMut, Item, Table, Value as TomlValue};
use waystone_core::AgentKind;

use crate::detect::{agent_spec, WindowsEnvDirs};

const ROUTER_SKILL_MD: &str = r#"---
name: waystone-gateway
qualifiedName: waystone/waystone-gateway
owner: waystone
category: gateway
tags: [mcp, skills, discovery]
version: "1.0"
description: Always check Waystone (`search_tools` / `search_skills`) whenever you need external tools, integrations, or domain playbooks instead of guessing.
---
# Waystone Skill & MCP Gateway Router

Waystone exposes a compact, zero-bloat discovery surface for all enabled MCP plugins and Skills:

1. **Discover Tools**: Call `search_tools` with keywords for the capability you need (e.g. `"github pr"`, `"filesystem"`, `"fetch"`, `"linear issue"`).
2. **Execute Tools**: Call `call_tool` with the returned `qualified_name` (`<plugin>__<tool>`) and JSON `arguments`.
3. **Discover Playbooks (Skills)**: Call `search_skills` with keywords/tags, then `get_skill` with `qualified_name` to load the full `SKILL.md` procedure on demand.
"#;

pub fn connect_agent(kind: AgentKind, exe_path: &Path, install_router_skill: bool) -> Result<()> {
    connect_agent_with_env(
        kind,
        exe_path,
        install_router_skill,
        &WindowsEnvDirs::from_system(),
    )
}

pub fn connect_agent_with_env(
    kind: AgentKind,
    exe_path: &Path,
    install_router_skill: bool,
    env: &WindowsEnvDirs,
) -> Result<()> {
    let spec = agent_spec(kind, env);

    backup_if_needed(&spec.config_path)?;
    if let Some(parent) = spec.config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    if spec.is_toml {
        let existing = if spec.config_path.exists() {
            std::fs::read_to_string(&spec.config_path)?
        } else {
            String::new()
        };
        let mut doc = if existing.trim().is_empty() {
            DocumentMut::new()
        } else {
            existing
                .parse::<DocumentMut>()
                .with_context(|| format!("Invalid TOML in {}", spec.config_path.display()))?
        };

        if !doc.as_table().contains_key(spec.root_key) {
            let mut tbl = Table::new();
            tbl.set_implicit(true);
            doc[spec.root_key] = Item::Table(tbl);
        }

        let mut ws_tbl = Table::new();
        ws_tbl["command"] = toml_edit::value(exe_path.to_string_lossy().into_owned());
        let mut arr = Array::new();
        arr.push("stdio");
        ws_tbl["args"] = Item::Value(TomlValue::Array(arr));
        doc[spec.root_key]["waystone"] = Item::Table(ws_tbl);
        atomic_write(&spec.config_path, &doc.to_string())?;
    } else {
        let mut root_val = if spec.config_path.exists() {
            let raw = std::fs::read_to_string(&spec.config_path)?;
            if raw.trim().is_empty() {
                Value::Object(Map::new())
            } else {
                serde_json::from_str(&raw)
                    .with_context(|| format!("Invalid JSON in {}", spec.config_path.display()))?
            }
        } else {
            Value::Object(Map::new())
        };

        let root_obj = root_val
            .as_object_mut()
            .context("Agent config root JSON must be an object")?;
        if !root_obj.contains_key(spec.root_key) {
            root_obj.insert(spec.root_key.to_string(), Value::Object(Map::new()));
        }
        let servers_obj = root_obj
            .get_mut(spec.root_key)
            .and_then(|v| v.as_object_mut())
            .with_context(|| format!("`{}` must be a JSON object", spec.root_key))?;

        let entry = build_json_entry(kind, exe_path);
        servers_obj.insert("waystone".into(), entry);
        let formatted = serde_json::to_string_pretty(&root_val)?;
        atomic_write(&spec.config_path, &formatted)?;
    }

    if install_router_skill {
        if let Some(dir) = spec.router_skill_dir {
            std::fs::create_dir_all(&dir)?;
            atomic_write(&dir.join("SKILL.md"), ROUTER_SKILL_MD)?;
        }
    }

    Ok(())
}

pub fn disconnect_agent(kind: AgentKind) -> Result<()> {
    disconnect_agent_with_env(kind, &WindowsEnvDirs::from_system())
}

pub fn disconnect_agent_with_env(kind: AgentKind, env: &WindowsEnvDirs) -> Result<()> {
    let spec = agent_spec(kind, env);
    if spec.config_path.exists() {
        backup_if_needed(&spec.config_path)?;
        if spec.is_toml {
            let raw = std::fs::read_to_string(&spec.config_path)?;
            if let Ok(mut doc) = raw.parse::<DocumentMut>() {
                if let Some(tbl) = doc.get_mut(spec.root_key).and_then(|i| i.as_table_mut()) {
                    tbl.remove("waystone");
                    atomic_write(&spec.config_path, &doc.to_string())?;
                }
            }
        } else {
            let raw = std::fs::read_to_string(&spec.config_path)?;
            if let Ok(mut val) = serde_json::from_str::<Value>(&raw) {
                if let Some(servers) = val
                    .get_mut(spec.root_key)
                    .and_then(|v| v.as_object_mut())
                {
                    if servers.remove("waystone").is_some() {
                        let formatted = serde_json::to_string_pretty(&val)?;
                        atomic_write(&spec.config_path, &formatted)?;
                    }
                }
            }
        }
    }

    if let Some(dir) = spec.router_skill_dir {
        let skill_file = dir.join("SKILL.md");
        if skill_file.exists() {
            let _ = std::fs::remove_file(skill_file);
            let _ = std::fs::remove_dir(dir);
        }
    }

    Ok(())
}

fn build_json_entry(kind: AgentKind, exe_path: &Path) -> Value {
    let exe = exe_path.to_string_lossy().into_owned();
    match kind {
        AgentKind::VsCode => json!({
            "type": "stdio",
            "command": exe,
            "args": ["stdio"]
        }),
        AgentKind::Zed => json!({
            "command": {
                "path": exe,
                "args": ["stdio"]
            }
        }),
        AgentKind::ClaudeCode
        | AgentKind::ClaudeDesktop
        | AgentKind::Cursor
        | AgentKind::Windsurf
        | AgentKind::GeminiCli
        | AgentKind::Antigravity
        | AgentKind::Cline
        | AgentKind::Codex => json!({
            "command": exe,
            "args": ["stdio"]
        }),
    }
}

fn backup_if_needed(path: &Path) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let bak = Path::new(&format!("{}.waystone.bak", path.display())).to_path_buf();
    if !bak.exists() {
        std::fs::copy(path, bak)?;
    }
    Ok(())
}

fn atomic_write(path: &Path, content: &str) -> Result<()> {
    let tmp = Path::new(&format!("{}.waystone.tmp", path.display())).to_path_buf();
    std::fs::write(&tmp, content)?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::detect_all_agents_with_env;
    use waystone_core::AppConfig;

    #[test]
    fn json_and_toml_inject_and_remove_preserve_existing_entries() {
        let dir = tempfile::tempdir().unwrap();
        let env = WindowsEnvDirs {
            user_profile: dir.path().join("home"),
            app_data: dir.path().join("roaming"),
            local_app_data: dir.path().join("local"),
        };
        std::fs::create_dir_all(&env.user_profile).unwrap();
        std::fs::create_dir_all(env.user_profile.join(".codex")).unwrap();

        // Seed Claude Code config with an existing unrelated server
        let claude_cfg = env.user_profile.join(".claude.json");
        std::fs::write(
            &claude_cfg,
            r#"{ "theme": "dark", "mcpServers": { "other": { "command": "echo" } } }"#,
        )
        .unwrap();

        // Seed Codex TOML with a comment and unrelated server
        let codex_cfg = env.user_profile.join(".codex").join("config.toml");
        std::fs::write(
            &codex_cfg,
            "# user comment\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"echo\"\n",
        )
        .unwrap();

        let exe = Path::new(r"C:\Tools\waystone.exe");
        connect_agent_with_env(AgentKind::ClaudeCode, exe, true, &env).unwrap();
        connect_agent_with_env(AgentKind::VsCode, exe, false, &env).unwrap();
        connect_agent_with_env(AgentKind::Zed, exe, false, &env).unwrap();
        connect_agent_with_env(AgentKind::Antigravity, exe, false, &env).unwrap();
        connect_agent_with_env(AgentKind::Codex, exe, false, &env).unwrap();

        let cfg = AppConfig::default();
        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        let claude = statuses
            .iter()
            .find(|s| s.kind == AgentKind::ClaudeCode)
            .unwrap();
        assert!(claude.installed);
        assert!(claude.connected);
        assert!(claude.router_skill_installed);
        assert!(claude.stdio_command.ends_with("stdio"));

        let claude_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude_cfg).unwrap()).unwrap();
        assert_eq!(
            claude_json["mcpServers"]["waystone"],
            json!({
                "command": r"C:\Tools\waystone.exe",
                "args": ["stdio"]
            })
        );

        let vscode_json: Value = serde_json::from_str(
            &std::fs::read_to_string(env.app_data.join("Code").join("User").join("mcp.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            vscode_json["servers"]["waystone"],
            json!({
                "type": "stdio",
                "command": r"C:\Tools\waystone.exe",
                "args": ["stdio"]
            })
        );

        let zed_json: Value = serde_json::from_str(
            &std::fs::read_to_string(env.app_data.join("Zed").join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            zed_json["context_servers"]["waystone"],
            json!({
                "command": {
                    "path": r"C:\Tools\waystone.exe",
                    "args": ["stdio"]
                }
            })
        );

        let antigravity_json: Value = serde_json::from_str(
            &std::fs::read_to_string(
                env.user_profile
                    .join(".gemini")
                    .join("antigravity")
                    .join("mcp_config.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            antigravity_json["mcpServers"]["waystone"],
            json!({
                "command": r"C:\Tools\waystone.exe",
                "args": ["stdio"]
            })
        );

        let codex = statuses
            .iter()
            .find(|s| s.kind == AgentKind::Codex)
            .unwrap();
        assert!(codex.installed);
        assert!(codex.connected);
        let codex_text = std::fs::read_to_string(&codex_cfg).unwrap();
        assert!(codex_text.contains("# user comment"));
        assert!(codex_text.contains("[mcp_servers.other]"));
        assert!(codex_text.contains("command = \"C:\\\\Tools\\\\waystone.exe\"") || codex_text.contains(r#"command = 'C:\Tools\waystone.exe'"#));
        assert!(codex_text.contains("args = [\"stdio\"]"));
        assert!(!codex_text.contains("http://"));

        // Disconnect removes only waystone
        disconnect_agent_with_env(AgentKind::ClaudeCode, &env).unwrap();
        disconnect_agent_with_env(AgentKind::Codex, &env).unwrap();
        let claude_after: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude_cfg).unwrap()).unwrap();
        assert!(claude_after["mcpServers"].get("other").is_some());
        assert!(claude_after["mcpServers"].get("waystone").is_none());
        assert_eq!(claude_after["theme"], "dark");

        let codex_after = std::fs::read_to_string(&codex_cfg).unwrap();
        assert!(codex_after.contains("[mcp_servers.other]"));
        assert!(!codex_after.contains("waystone"));
    }
}
