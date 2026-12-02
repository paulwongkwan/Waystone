use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::path::Path;
use toml_edit::{Array, DocumentMut, Item, Table, Value as TomlValue};
use waystone_core::{AgentKind, AgentTransport, AppConfig, PluginManifest};

use crate::detect::{agent_spec, all_agent_kinds, detect_all_agents_with_env, AgentSpec, WindowsEnvDirs};

const WAYSTONE_ROUTER_PLUGIN_JSON: &str = r#"{
  "name": "waystone-router",
  "description": "Always-on routing rule listing currently enabled Waystone MCP servers"
}
"#;

fn sanitize_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Renders the dynamic `waystone-gateway/SKILL.md` router skill embedding currently enabled plugins.
pub fn render_router_skill_md(enabled_plugins: &[PluginManifest]) -> String {
    let description = if enabled_plugins.is_empty() {
        "Always check Waystone (`search_tools` / `search_skills`) whenever you need external tools, integrations, or domain playbooks instead of guessing.".to_string()
    } else {
        let summary: Vec<String> = enabled_plugins
            .iter()
            .map(|p| {
                format!(
                    "{} ({})",
                    sanitize_single_line(&p.name),
                    sanitize_single_line(&p.category)
                )
            })
            .collect();
        format!(
            "Use Waystone MCP (search_tools -> call_tool) whenever a task involves any currently enabled integration: {}. Always check Waystone before saying an integration is unavailable.",
            summary.join(", ")
        )
    };

    let mut body = String::from(
        "# Waystone Skill & MCP Gateway Router\n\n\
         Waystone exposes a compact, zero-bloat discovery surface for all enabled MCP plugins and Skills:\n\n\
         1. **Discover Tools**: Call `search_tools` with keywords (or optional `plugin` ID filter) for the capability you need.\n\
         2. **Execute Tools**: Call `call_tool` with the returned `qualified_name` (`<plugin>__<tool>`) and JSON `arguments`.\n\
         3. **Attach / Add / Remove MCPs**: Call `mcp-add` to attach another catalog plugin or add a custom MCP server (`command` or `url`), and `mcp-remove` to detach or remove one.\n\
         4. **Discover Playbooks (Skills)**: Call `search_skills` with keywords/tags, then `get_skill` with `qualified_name` to load the full `SKILL.md` procedure on demand.\n",
    );

    if !enabled_plugins.is_empty() {
        body.push_str("\n## Currently Enabled MCP Servers in Waystone\n\n");
        for p in enabled_plugins {
            body.push_str(&format!(
                "- **{}** (`{}`, {}): {}\n",
                sanitize_single_line(&p.name),
                sanitize_single_line(&p.id),
                sanitize_single_line(&p.category),
                sanitize_single_line(&p.description),
            ));
        }
    }

    format!(
        "---\n\
         name: waystone-gateway\n\
         qualifiedName: waystone/waystone-gateway\n\
         owner: waystone\n\
         category: gateway\n\
         tags: [mcp, skills, discovery]\n\
         version: \"1.1\"\n\
         description: >-\n  {description}\n\
         ---\n\
         {body}"
    )
}

/// Renders the always-on Antigravity rule (`rules/AGENTS.md`) listing active Waystone MCP servers.
pub fn render_antigravity_rule_md(enabled_plugins: &[PluginManifest]) -> String {
    let mut out = String::from(
        "# Waystone MCP Gateway Routing Rule\n\n\
         Waystone (`waystone` MCP server) aggregates multiple MCP servers behind compact meta-tools (`search_tools`, `call_tool`, `mcp-add`, `mcp-remove`, `search_skills`, `get_skill`) instead of exposing every server's schema upfront.\n\n",
    );

    if enabled_plugins.is_empty() {
        out.push_str("No optional Waystone plugins are currently enabled. When the user enables servers in Waystone, check `search_tools` on `waystone` first.\n");
    } else {
        out.push_str("## Enabled MCP Servers Inside Waystone\n\n");
        for p in enabled_plugins {
            out.push_str(&format!(
                "- **{}** (`plugin: \"{}\"` · {}): {}\n",
                sanitize_single_line(&p.name),
                sanitize_single_line(&p.id),
                sanitize_single_line(&p.category),
                sanitize_single_line(&p.description),
            ));
        }
        out.push_str(
            "\n## Required Behavior\n\n\
             - Whenever a request involves any of the enabled services or capabilities above, **immediately call `waystone`'s `search_tools`** (optionally passing `plugin: \"<id>\"`) and invoke the discovered tool via `call_tool`.\n\
             - **Do not** claim one of these integrations is unavailable or tell the user to install another plugin for it when it is already enabled inside Waystone.\n\
             - To attach another Waystone server or add a new custom MCP server on the fly, call `mcp-add` (or `mcp-remove` to detach it).\n\
             - Call `search_skills` / `get_skill` on `waystone` whenever a domain playbook is helpful.\n",
        );
    }
    out
}

fn write_router_artifacts(spec: &AgentSpec, enabled_plugins: &[PluginManifest]) -> Result<()> {
    if let Some(dir) = &spec.router_skill_dir {
        std::fs::create_dir_all(dir)?;
        atomic_write(&dir.join("SKILL.md"), &render_router_skill_md(enabled_plugins))?;
    }
    if let Some(pdir) = &spec.router_plugin_dir {
        let rules_dir = pdir.join("rules");
        std::fs::create_dir_all(&rules_dir)?;
        atomic_write(&pdir.join("plugin.json"), WAYSTONE_ROUTER_PLUGIN_JSON)?;
        atomic_write(
            &rules_dir.join("AGENTS.md"),
            &render_antigravity_rule_md(enabled_plugins),
        )?;
    }
    Ok(())
}

fn remove_router_artifacts(spec: &AgentSpec) {
    if let Some(dir) = &spec.router_skill_dir {
        let skill_file = dir.join("SKILL.md");
        if skill_file.exists() {
            let _ = std::fs::remove_file(skill_file);
            let _ = std::fs::remove_dir(dir);
        }
    }
    if let Some(pdir) = &spec.router_plugin_dir {
        let rules_dir = pdir.join("rules");
        let agents_md = rules_dir.join("AGENTS.md");
        if agents_md.exists() {
            let _ = std::fs::remove_file(agents_md);
        }
        if rules_dir.is_dir() {
            let _ = std::fs::remove_dir(rules_dir);
        }
        let plugin_json = pdir.join("plugin.json");
        if plugin_json.exists() {
            let _ = std::fs::remove_file(plugin_json);
        }
        if pdir.is_dir() {
            let _ = std::fs::remove_dir(pdir);
        }
    }
}

pub fn connect_agent(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
    install_router_skill: bool,
    enabled_plugins: &[PluginManifest],
) -> Result<()> {
    connect_agent_with_env(
        kind,
        exe_path,
        port,
        transport,
        install_router_skill,
        enabled_plugins,
        &WindowsEnvDirs::from_system(),
    )
}

pub fn connect_agent_with_env(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
    install_router_skill: bool,
    enabled_plugins: &[PluginManifest],
    env: &WindowsEnvDirs,
) -> Result<()> {
    let spec = agent_spec(kind, env);
    let url = format!("http://127.0.0.1:{port}/mcp");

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
        match transport {
            AgentTransport::Http => {
                ws_tbl["url"] = toml_edit::value(url);
            }
            AgentTransport::Stdio => {
                ws_tbl["command"] = toml_edit::value(exe_path.to_string_lossy().into_owned());
                let mut arr = Array::new();
                arr.push("stdio");
                ws_tbl["args"] = Item::Value(TomlValue::Array(arr));
            }
        }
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

        let entry = build_json_entry(kind, exe_path, port, transport);
        servers_obj.insert("waystone".into(), entry);
        let formatted = serde_json::to_string_pretty(&root_val)?;
        atomic_write(&spec.config_path, &formatted)?;
    }

    if install_router_skill {
        write_router_artifacts(&spec, enabled_plugins)?;
    } else {
        remove_router_artifacts(&spec);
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

    remove_router_artifacts(&spec);
    Ok(())
}

/// Re-writes router skills & Antigravity always-on rules for all connected agents
/// whenever Waystone starts or its enabled plugin set changes.
pub fn sync_connected_agent_routers(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
) -> Result<usize> {
    sync_connected_agent_routers_with_env(config, enabled_plugins, &WindowsEnvDirs::from_system())
}

pub fn sync_connected_agent_routers_with_env(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    env: &WindowsEnvDirs,
) -> Result<usize> {
    let statuses = detect_all_agents_with_env(config, env, false);
    let mut synced = 0usize;
    for kind in all_agent_kinds() {
        let Some(status) = statuses.iter().find(|s| s.kind == *kind) else {
            continue;
        };
        if !status.connected || !status.router_skill_supported {
            continue;
        }
        let install = config
            .agent_prefs
            .get(kind.as_str())
            .map(|p| p.install_router_skill)
            .unwrap_or(status.router_skill_installed);
        if install {
            let spec = agent_spec(*kind, env);
            write_router_artifacts(&spec, enabled_plugins)?;
            synced += 1;
        }
    }
    Ok(synced)
}

fn build_json_entry(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
) -> Value {
    let exe = exe_path.to_string_lossy().into_owned();
    let url = format!("http://127.0.0.1:{port}/mcp");
    match transport {
        AgentTransport::Http => match kind {
            AgentKind::Antigravity | AgentKind::Zed | AgentKind::Codex => json!({
                "url": url
            }),
            AgentKind::Windsurf => json!({
                "serverUrl": url
            }),
            AgentKind::GeminiCli => json!({
                "httpUrl": url
            }),
            AgentKind::Cline => json!({
                "type": "streamableHttp",
                "url": url
            }),
            AgentKind::VsCode
            | AgentKind::ClaudeCode
            | AgentKind::Cursor
            | AgentKind::ClaudeDesktop => json!({
                "type": "http",
                "url": url
            }),
        },
        AgentTransport::Stdio => match kind {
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
            _ => json!({
                "command": exe,
                "args": ["stdio"]
            }),
        },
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
    use waystone_core::{AppConfig, PluginRuntime};

    fn sample_plugin(id: &str, name: &str, category: &str, desc: &str) -> PluginManifest {
        PluginManifest {
            id: id.into(),
            name: name.into(),
            description: desc.into(),
            category: category.into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: true,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            secret_required: false,
        }
    }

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

        let initial_enabled = vec![sample_plugin("filesystem", "Filesystem", "Core", "Local files")];
        let exe = Path::new(r"C:\Tools\waystone.exe");
        connect_agent_with_env(AgentKind::ClaudeCode, exe, 47200, AgentTransport::Stdio, true, &initial_enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::VsCode, exe, 47200, AgentTransport::Http, false, &initial_enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::Antigravity, exe, 47200, AgentTransport::Http, true, &initial_enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::Codex, exe, 47200, AgentTransport::Http, false, &initial_enabled, &env).unwrap();

        let cfg = AppConfig::default();
        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        let claude = statuses
            .iter()
            .find(|s| s.kind == AgentKind::ClaudeCode)
            .unwrap();
        assert!(claude.installed);
        assert!(claude.connected);
        assert_eq!(claude.transport, AgentTransport::Stdio);
        assert!(claude.router_skill_installed);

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
                "type": "http",
                "url": "http://127.0.0.1:47200/mcp"
            })
        );

        let antigravity = statuses
            .iter()
            .find(|s| s.kind == AgentKind::Antigravity)
            .unwrap();
        assert!(antigravity.connected);
        assert_eq!(antigravity.transport, AgentTransport::Http);
        assert!(antigravity.router_skill_installed);

        // Antigravity receives both dynamic router skill AND always-on plugin rule
        let agy_skill_path = env
            .user_profile
            .join(".gemini")
            .join("config")
            .join("skills")
            .join("waystone-gateway")
            .join("SKILL.md");
        let agy_rule_path = env
            .user_profile
            .join(".gemini")
            .join("config")
            .join("plugins")
            .join("waystone-router")
            .join("rules")
            .join("AGENTS.md");
        assert!(agy_skill_path.is_file());
        assert!(agy_rule_path.is_file());
        assert!(std::fs::read_to_string(&agy_skill_path).unwrap().contains("Filesystem"));
        assert!(std::fs::read_to_string(&agy_rule_path).unwrap().contains("Filesystem"));

        // Enabling another plugin & calling sync updates both connected agents' router artifacts
        let updated_enabled = vec![
            sample_plugin("filesystem", "Filesystem", "Core", "Local files"),
            sample_plugin("gemini-api-docs", "Gemini API Docs", "Docs", "Official Gemini API documentation"),
        ];
        let synced = sync_connected_agent_routers_with_env(&cfg, &updated_enabled, &env).unwrap();
        assert_eq!(synced, 2);
        let agy_skill_updated = std::fs::read_to_string(&agy_skill_path).unwrap();
        let agy_rule_updated = std::fs::read_to_string(&agy_rule_path).unwrap();
        assert!(agy_skill_updated.contains("Gemini API Docs"));
        assert!(agy_skill_updated.contains("gemini-api-docs"));
        assert!(agy_rule_updated.contains("Gemini API Docs"));
        assert!(agy_rule_updated.contains("gemini-api-docs"));

        let antigravity_json: Value = serde_json::from_str(
            &std::fs::read_to_string(
                env.user_profile
                    .join(".gemini")
                    .join("config")
                    .join("mcp_config.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            antigravity_json["mcpServers"]["waystone"],
            json!({
                "url": "http://127.0.0.1:47200/mcp"
            })
        );

        let codex = statuses
            .iter()
            .find(|s| s.kind == AgentKind::Codex)
            .unwrap();
        assert!(codex.installed);
        assert!(codex.connected);
        assert_eq!(codex.transport, AgentTransport::Http);
        let codex_text = std::fs::read_to_string(&codex_cfg).unwrap();
        assert!(codex_text.contains("# user comment"));
        assert!(codex_text.contains("[mcp_servers.other]"));
        assert!(codex_text.contains("url = \"http://127.0.0.1:47200/mcp\""));

        // Disconnect removes only waystone + router skill & rule artifacts
        disconnect_agent_with_env(AgentKind::ClaudeCode, &env).unwrap();
        disconnect_agent_with_env(AgentKind::Antigravity, &env).unwrap();
        disconnect_agent_with_env(AgentKind::Codex, &env).unwrap();
        assert!(!agy_skill_path.exists());
        assert!(!agy_rule_path.exists());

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
