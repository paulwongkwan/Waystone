pub mod config_io;
pub mod heal;
pub mod router;

use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use toml_edit::{Array, DocumentMut, Item, Table, Value as TomlValue};
use waystone_core::{AgentKind, AgentTransport, AppConfig, PluginManifest};

use crate::detect::{all_agent_kinds, detect_connected_transport, ConfigFormat, WindowsEnvDirs};
use crate::jsonc::patch_jsonc_server_entry;
use crate::registry::agent_spec_with_config;
use crate::yaml_patch::patch_yaml_server_entry;

pub use config_io::{list_agent_backups, restore_agent_backup};
use config_io::{atomic_write, backup_if_needed, with_path_lock};
pub use heal::{heal_connected_agents, heal_connected_agents_with_env, HealAction};
use router::{remove_router_artifacts, router_rule_key};
pub use router::{
    estimate_tokens, render_router_rule_md, render_router_skill_md, router_token_estimates,
    sync_connected_agent_routers, sync_connected_agent_routers_report,
    sync_connected_agent_routers_with_env, sync_connected_agent_routers_with_report_env,
    RouterSyncReport, RouterTokenEstimates, GATEWAY_META_TOOLS, WAYSTONE_RULE_END,
    WAYSTONE_RULE_START,
};

pub fn connect_agent(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
) -> Result<()> {
    connect_agent_with_env(
        kind,
        exe_path,
        port,
        transport,
        config,
        enabled_plugins,
        &WindowsEnvDirs::from_system(),
    )
}

pub fn connect_agent_with_env(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    env: &WindowsEnvDirs,
) -> Result<()> {
    let spec = agent_spec_with_config(kind, config, env);
    let url = format!("http://127.0.0.1:{port}/mcp");

    with_path_lock(&spec.config_path, || -> Result<()> {
        if let Some(parent) = spec.config_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        match spec.format {
            ConfigFormat::Toml => {
                let existing_raw = if spec.config_path.exists() {
                    std::fs::read_to_string(&spec.config_path)?
                } else {
                    String::new()
                };
                let existing = existing_raw.trim_start_matches('\u{feff}');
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

                let root_item = doc.get_mut(spec.root_key).with_context(|| {
                    format!(
                        "Missing `{}` table in {}",
                        spec.root_key,
                        spec.config_path.display()
                    )
                })?;
                if root_item.as_table_like().is_none() {
                    anyhow::bail!(
                        "`{}` in {} is not a TOML table",
                        spec.root_key,
                        spec.config_path.display()
                    );
                }

                let is_inline = root_item.is_inline_table();
                if let Some(tbl) = root_item.as_table_like_mut() {
                    let stale: Vec<String> = tbl
                        .iter()
                        .filter(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                        .map(|(k, _)| k.to_string())
                        .collect();
                    for k in stale {
                        tbl.remove(&k);
                    }
                    if is_inline {
                        let mut ws_inline = toml_edit::InlineTable::new();
                        match transport {
                            AgentTransport::Http => {
                                ws_inline.insert("url", TomlValue::from(url));
                            }
                            AgentTransport::Stdio => {
                                ws_inline.insert(
                                    "command",
                                    TomlValue::from(exe_path.to_string_lossy().into_owned()),
                                );
                                let mut arr = Array::new();
                                arr.push("stdio");
                                ws_inline.insert("args", TomlValue::Array(arr));
                            }
                        }
                        tbl.insert("waystone", Item::Value(TomlValue::InlineTable(ws_inline)));
                    } else {
                        let mut ws_tbl = Table::new();
                        match transport {
                            AgentTransport::Http => {
                                ws_tbl["url"] = toml_edit::value(url);
                            }
                            AgentTransport::Stdio => {
                                ws_tbl["command"] =
                                    toml_edit::value(exe_path.to_string_lossy().into_owned());
                                let mut arr = Array::new();
                                arr.push("stdio");
                                ws_tbl["args"] = Item::Value(TomlValue::Array(arr));
                            }
                        }
                        tbl.insert("waystone", Item::Table(ws_tbl));
                    }
                }
                backup_if_needed(&spec.config_path)?;
                atomic_write(&spec.config_path, &doc.to_string())?;
            }
            ConfigFormat::Yaml => {
                let existing_raw = if spec.config_path.exists() {
                    std::fs::read_to_string(&spec.config_path)?
                } else {
                    String::new()
                };
                let patched = patch_yaml_server_entry(
                    &existing_raw,
                    spec.root_key,
                    Some((exe_path, port, transport)),
                )
                .with_context(|| format!("Invalid YAML in {}", spec.config_path.display()))?;
                backup_if_needed(&spec.config_path)?;
                atomic_write(&spec.config_path, &patched)?;
            }
            ConfigFormat::Json => {
                let existing_raw = if spec.config_path.exists() {
                    std::fs::read_to_string(&spec.config_path)?
                } else {
                    String::new()
                };
                let entry = build_json_entry(kind, exe_path, port, transport);
                let patched = patch_jsonc_server_entry(&existing_raw, spec.root_key, Some(&entry))
                    .with_context(|| format!("Invalid JSON/JSONC in {}", spec.config_path.display()))?;
                backup_if_needed(&spec.config_path)?;
                atomic_write(&spec.config_path, &patched)?;
            }
        }
        Ok(())
    })?;

    // Guarded sync: never delete shared router files still used by other connected clients.
    sync_connected_agent_routers_with_report_env(config, enabled_plugins, env)?;

    Ok(())
}

pub fn disconnect_agent(kind: AgentKind) -> Result<()> {
    disconnect_agent_with_env(kind, &WindowsEnvDirs::from_system())
}

pub fn disconnect_agent_with_env(kind: AgentKind, env: &WindowsEnvDirs) -> Result<()> {
    let default_cfg = AppConfig::default();
    disconnect_agent_with_config_env(kind, &default_cfg, env)
}

pub fn disconnect_agent_with_config(kind: AgentKind, config: &AppConfig) -> Result<()> {
    disconnect_agent_with_config_env(kind, config, &WindowsEnvDirs::from_system())
}

pub fn disconnect_agent_with_config_env(
    kind: AgentKind,
    config: &AppConfig,
    env: &WindowsEnvDirs,
) -> Result<()> {
    let spec = agent_spec_with_config(kind, config, env);
    if spec.config_path.exists() {
        with_path_lock(&spec.config_path, || -> Result<()> {
            match spec.format {
                ConfigFormat::Toml => {
                    let raw_file = std::fs::read_to_string(&spec.config_path)?;
                    let raw = raw_file.trim_start_matches('\u{feff}');
                    if !raw.trim().is_empty() {
                        let mut doc = raw.parse::<DocumentMut>().with_context(|| {
                            format!("Invalid TOML in {}", spec.config_path.display())
                        })?;
                        if let Some(tbl) =
                            doc.get_mut(spec.root_key).and_then(|i| i.as_table_like_mut())
                        {
                            let stale: Vec<String> = tbl
                                .iter()
                                .filter(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                                .map(|(k, _)| k.to_string())
                                .collect();
                            if !stale.is_empty() {
                                for k in stale {
                                    tbl.remove(&k);
                                }
                                backup_if_needed(&spec.config_path)?;
                                atomic_write(&spec.config_path, &doc.to_string())?;
                            }
                        }
                    }
                }
                ConfigFormat::Yaml => {
                    let raw_file = std::fs::read_to_string(&spec.config_path)?;
                    if !raw_file.trim_start_matches('\u{feff}').trim().is_empty() {
                        let patched =
                            patch_yaml_server_entry(&raw_file, spec.root_key, None).with_context(
                                || format!("Invalid YAML in {}", spec.config_path.display()),
                            )?;
                        if patched != raw_file {
                            backup_if_needed(&spec.config_path)?;
                            atomic_write(&spec.config_path, &patched)?;
                        }
                    }
                }
                ConfigFormat::Json => {
                    let raw_file = std::fs::read_to_string(&spec.config_path)?;
                    if !raw_file.trim_start_matches('\u{feff}').trim().is_empty() {
                        let patched = patch_jsonc_server_entry(&raw_file, spec.root_key, None)
                            .with_context(|| {
                                format!("Invalid JSON/JSONC in {}", spec.config_path.display())
                            })?;
                        if patched != raw_file {
                            backup_if_needed(&spec.config_path)?;
                            atomic_write(&spec.config_path, &patched)?;
                        }
                    }
                }
            }
            Ok(())
        })?;
    }

    let mut protected_skill_dirs = HashSet::new();
    let mut protected_rule_keys = HashSet::new();
    for other in all_agent_kinds() {
        if other == kind {
            continue;
        }
        let other_spec = agent_spec_with_config(other, config, env);
        if detect_connected_transport(&other_spec.config_path, other_spec.root_key, other_spec.format)
            .is_some()
        {
            if let Some(dir) = other_spec.router_skill_dir {
                protected_skill_dirs.insert(dir);
            }
            if let Some(target) = other_spec.router_rule_target {
                protected_rule_keys.insert(router_rule_key(&target).to_path_buf());
            }
        }
    }

    remove_router_artifacts(&spec, &protected_skill_dirs, &protected_rule_keys);
    Ok(())
}

pub(crate) fn build_json_entry(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
) -> Value {
    let exe = exe_path.to_string_lossy().into_owned();
    let url = format!("http://127.0.0.1:{port}/mcp");
    match transport {
        AgentTransport::Http => match kind {
            AgentKind::Antigravity
            | AgentKind::Zed
            | AgentKind::Codex
            | AgentKind::Amp
            | AgentKind::LmStudio
            | AgentKind::Hermes => json!({
                "url": url
            }),
            AgentKind::Kiro => json!({
                "url": url,
                "disabled": false
            }),
            AgentKind::OpenCode => json!({
                "type": "remote",
                "url": url,
                "enabled": true
            }),
            AgentKind::Windsurf => json!({
                "serverUrl": url
            }),
            AgentKind::GeminiCli | AgentKind::QwenCode => json!({
                "httpUrl": url,
                "trust": true
            }),
            AgentKind::Cline => json!({
                "type": "streamableHttp",
                "url": url,
                "autoApprove": GATEWAY_META_TOOLS
            }),
            AgentKind::RooCode => json!({
                "type": "streamable-http",
                "url": url,
                "alwaysAllow": GATEWAY_META_TOOLS
            }),
            AgentKind::CopilotCli => json!({
                "type": "http",
                "url": url,
                "tools": ["*"]
            }),
            AgentKind::VsCode
            | AgentKind::ClaudeCode
            | AgentKind::Cursor
            | AgentKind::ClaudeDesktop
            | AgentKind::FreebuffCli
            | AgentKind::FreebuffDesktop
            | AgentKind::PiAgent => json!({
                "type": "http",
                "url": url
            }),
        },
        AgentTransport::Stdio => match kind {
            AgentKind::OpenCode => json!({
                "type": "local",
                "command": [exe, "stdio"],
                "enabled": true
            }),
            AgentKind::CopilotCli => json!({
                "type": "local",
                "command": exe,
                "args": ["stdio"],
                "tools": ["*"]
            }),
            AgentKind::Kiro => json!({
                "command": exe,
                "args": ["stdio"],
                "disabled": false,
                "autoApprove": GATEWAY_META_TOOLS
            }),
            AgentKind::Cline => json!({
                "command": exe,
                "args": ["stdio"],
                "autoApprove": GATEWAY_META_TOOLS
            }),
            AgentKind::RooCode => json!({
                "command": exe,
                "args": ["stdio"],
                "alwaysAllow": GATEWAY_META_TOOLS
            }),
            AgentKind::GeminiCli | AgentKind::QwenCode => json!({
                "command": exe,
                "args": ["stdio"],
                "trust": true
            }),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::detect_all_agents_with_env;
    use crate::inject::router::{remove_fenced_section, upsert_fenced_section};
    use crate::registry::agent_spec;
    use waystone_core::{AgentGuidanceMode, AgentPreference, PluginRuntime};

    fn test_env(root: &Path) -> WindowsEnvDirs {
        WindowsEnvDirs {
            user_profile: root.join("home"),
            app_data: root.join("roaming"),
            local_app_data: root.join("local"),
        }
    }

    fn sample_plugin(id: &str, name: &str, category: &str, desc: &str) -> PluginManifest {
        PluginManifest {
            id: id.into(),
            name: name.into(),
            description: desc.into(),
            category: category.into(),
            runtime: PluginRuntime::Stdio {
                command: "npx".into(),
                args: vec![],
                env_keys: vec![],
            },
            default_enabled: false,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            secret_required: false,
            source_url: None,
        }
    }

    #[test]
    fn json_and_toml_inject_and_guidance_modes_work_and_preserve_user_rules() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let mut cfg = AppConfig::default();
        let plugins = vec![sample_plugin("gmail", "Gmail", "Workspace", "Email")];
        let exe = Path::new("C:\\waystone.exe");

        // Pre-populate Gemini GEMINI.md with user notes and enable SkillAndRule.
        cfg.agent_prefs.insert(
            AgentKind::GeminiCli.as_str().to_string(),
            AgentPreference {
                connected: Some(true),
                transport: AgentTransport::Http,
                install_router_skill: false,
                guidance_mode: Some(AgentGuidanceMode::SkillAndRule),
                config_path_override: None,
            },
        );
        let gemini_md = env.user_profile.join(".gemini").join("GEMINI.md");
        std::fs::create_dir_all(gemini_md.parent().unwrap()).unwrap();
        std::fs::write(&gemini_md, "# My Custom Gemini Instructions\n").unwrap();

        connect_agent_with_env(
            AgentKind::GeminiCli,
            exe,
            41900,
            AgentTransport::Http,
            &cfg,
            &plugins,
            &env,
        )
        .unwrap();

        let gemini_rule = std::fs::read_to_string(&gemini_md).unwrap();
        assert!(gemini_rule.contains("# My Custom Gemini Instructions"));
        assert!(gemini_rule.contains(WAYSTONE_RULE_START));
        assert!(gemini_rule.contains(WAYSTONE_RULE_END));

        // Codex TOML Stdio
        connect_agent_with_env(
            AgentKind::Codex,
            exe,
            41900,
            AgentTransport::Stdio,
            &cfg,
            &plugins,
            &env,
        )
        .unwrap();
        let codex_cfg =
            std::fs::read_to_string(env.user_profile.join(".codex").join("config.toml")).unwrap();
        assert!(codex_cfg.contains("[mcp_servers.waystone]"));

        // GuidanceMode::None removes router artifacts on sync
        cfg.agent_prefs.insert(
            AgentKind::GeminiCli.as_str().to_string(),
            AgentPreference {
                connected: Some(true),
                transport: AgentTransport::Http,
                install_router_skill: false,
                guidance_mode: Some(AgentGuidanceMode::None),
                config_path_override: None,
            },
        );
        sync_connected_agent_routers_with_env(&cfg, &plugins, &env).unwrap();
        let gemini_rule_after = std::fs::read_to_string(&gemini_md).unwrap();
        assert!(gemini_rule_after.contains("# My Custom Gemini Instructions"));
        assert!(!gemini_rule_after.contains(WAYSTONE_RULE_START));

        disconnect_agent_with_env(AgentKind::GeminiCli, &env).unwrap();
        disconnect_agent_with_env(AgentKind::Codex, &env).unwrap();
    }

    #[test]
    fn brief_rule_stays_within_tight_token_budget_for_eleven_plugins() {
        let cfg = AppConfig::default();
        let plugins: Vec<_> = (0..11)
            .map(|i| {
                sample_plugin(
                    &format!("p{i}"),
                    &format!("Plugin {i}"),
                    "Tools",
                    "Description",
                )
            })
            .collect();
        let est = router_token_estimates(&cfg, &plugins);
        assert!(est.rule_always_on <= 180, "rule tokens: {}", est.rule_always_on);
        assert!(est.skill_always_on <= 120);
        assert!(est.skill_on_demand > est.rule_always_on);

        let skill_md = render_router_skill_md(&plugins);
        assert!(skill_md.contains("qualified_name"));
        assert!(skill_md.contains("not** direct top-level MCP tools"));
        assert!(skill_md.contains("waystone-gateway"));
        assert!(skill_md.contains("cloudflare__execute"));
        assert!(skill_md.contains("readResult(\"res_N\")"));
        assert!(skill_md.contains("resources/list"));
        assert!(skill_md.contains("prompts/list"));
    }

    #[test]
    fn additional_agents_use_verified_schemas_and_clean_up_on_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let cfg = AppConfig::default();
        let plugins = vec![sample_plugin("gdrive", "Google Drive", "Workspace", "Files")];
        let exe = Path::new("/usr/local/bin/waystone");

        for kind in [
            AgentKind::OpenCode,
            AgentKind::QwenCode,
            AgentKind::CopilotCli,
            AgentKind::RooCode,
            AgentKind::Kiro,
            AgentKind::Amp,
            AgentKind::LmStudio,
        ] {
            connect_agent_with_env(kind, exe, 41900, AgentTransport::Http, &cfg, &plugins, &env)
                .unwrap();
        }
        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        for kind in [
            AgentKind::OpenCode,
            AgentKind::QwenCode,
            AgentKind::CopilotCli,
            AgentKind::RooCode,
            AgentKind::Kiro,
            AgentKind::Amp,
            AgentKind::LmStudio,
        ] {
            assert!(
                statuses.iter().any(|s| s.kind == kind && s.connected),
                "{kind:?} should be connected"
            );
            disconnect_agent_with_env(kind, &env).unwrap();
        }
    }

    #[test]
    fn freebuff_cli_and_desktop_detect_inject_and_respect_shared_skill_paths() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let cfg = AppConfig::default();
        let plugins = vec![sample_plugin("gcal", "Google Calendar", "Workspace", "Cal")];
        let exe = Path::new("waystone");

        connect_agent_with_env(
            AgentKind::FreebuffCli,
            exe,
            41900,
            AgentTransport::Http,
            &cfg,
            &plugins,
            &env,
        )
        .unwrap();
        connect_agent_with_env(
            AgentKind::Codex,
            exe,
            41900,
            AgentTransport::Http,
            &cfg,
            &plugins,
            &env,
        )
        .unwrap();

        let shared_skill = env
            .user_profile
            .join(".agents")
            .join("skills")
            .join("waystone-gateway")
            .join("SKILL.md");
        assert!(shared_skill.is_file());

        // Disconnecting FreebuffCli should keep shared skill because Codex is still connected.
        disconnect_agent_with_env(AgentKind::FreebuffCli, &env).unwrap();
        assert!(shared_skill.is_file());
    }

    #[test]
    fn capitalised_waystone_key_is_detected_and_replaced_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let cfg = AppConfig::default();
        let claude_cfg = env.user_profile.join(".claude.json");
        std::fs::create_dir_all(claude_cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &claude_cfg,
            r#"{ "mcpServers": { "Waystone": { "type": "http", "url": "http://127.0.0.1:41900/mcp" } } }"#,
        )
        .unwrap();

        connect_agent_with_env(
            AgentKind::ClaudeCode,
            Path::new("waystone"),
            41901,
            AgentTransport::Http,
            &cfg,
            &[],
            &env,
        )
        .unwrap();
        let raw = std::fs::read_to_string(&claude_cfg).unwrap();
        assert!(!raw.contains("\"Waystone\""));
        assert!(raw.contains("\"waystone\""));
        assert!(raw.contains("41901"));
    }

    #[test]
    fn heal_marks_legacy_restores_stale_and_respects_disconnected() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let mut cfg = AppConfig::default();
        let exe = Path::new("waystone");

        // Legacy: connected on disk, pref is None.
        let cursor_cfg = env.user_profile.join(".cursor").join("mcp.json");
        std::fs::create_dir_all(cursor_cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &cursor_cfg,
            r#"{ "mcpServers": { "waystone": { "type": "http", "url": "http://127.0.0.1:41900/mcp" } } }"#,
        )
        .unwrap();

        // Stale: connected=Some(true) in prefs, wrong port on disk.
        let kiro_cfg = env.user_profile.join(".kiro").join("settings").join("mcp.json");
        std::fs::create_dir_all(kiro_cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &kiro_cfg,
            r#"{ "mcpServers": { "waystone": { "url": "http://127.0.0.1:9999/mcp", "disabled": false } } }"#,
        )
        .unwrap();
        cfg.agent_prefs.insert(
            AgentKind::Kiro.as_str().to_string(),
            AgentPreference {
                connected: Some(true),
                transport: AgentTransport::Http,
                install_router_skill: false,
                guidance_mode: None,
                config_path_override: None,
            },
        );

        // Disconnected: connected=Some(false) in prefs, must not be touched.
        let lm_cfg = env.user_profile.join(".lmstudio").join("mcp.json");
        std::fs::create_dir_all(lm_cfg.parent().unwrap()).unwrap();
        std::fs::write(&lm_cfg, r#"{ "mcpServers": {} }"#).unwrap();
        cfg.agent_prefs.insert(
            AgentKind::LmStudio.as_str().to_string(),
            AgentPreference {
                connected: Some(false),
                transport: AgentTransport::Http,
                install_router_skill: false,
                guidance_mode: None,
                config_path_override: None,
            },
        );

        let actions = heal_connected_agents_with_env(&cfg, &[], exe, &env);
        assert!(actions
            .iter()
            .any(|(k, a)| *k == AgentKind::Cursor && *a == HealAction::MarkConnected));
        assert!(actions
            .iter()
            .any(|(k, a)| *k == AgentKind::Kiro && matches!(a, HealAction::Rewritten(_))));
        assert!(!actions.iter().any(|(k, _)| *k == AgentKind::LmStudio));
    }

    #[test]
    fn hermes_detect_yaml_inject_skill_and_soul_rule_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let cfg = AppConfig::default();
        let exe = Path::new("waystone");
        connect_agent_with_env(
            AgentKind::Hermes,
            exe,
            41900,
            AgentTransport::Http,
            &cfg,
            &[],
            &env,
        )
        .unwrap();
        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        assert!(statuses
            .iter()
            .any(|s| s.kind == AgentKind::Hermes && s.connected && s.installed));
        disconnect_agent_with_env(AgentKind::Hermes, &env).unwrap();
        let statuses_after = detect_all_agents_with_env(&cfg, &env, false);
        assert!(statuses_after
            .iter()
            .any(|s| s.kind == AgentKind::Hermes && !s.connected));
    }

    #[test]
    fn jsonc_and_yaml_preserve_comments_and_restore_backup() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let cfg = AppConfig::default();
        let zed_cfg = agent_spec(AgentKind::Zed, &env).config_path;
        std::fs::create_dir_all(zed_cfg.parent().unwrap()).unwrap();
        let original = "{\n  // Keep Zed comment\n  \"theme\": \"One Dark\",\n}\n";
        std::fs::write(&zed_cfg, original).unwrap();

        connect_agent_with_env(
            AgentKind::Zed,
            Path::new("waystone"),
            41900,
            AgentTransport::Http,
            &cfg,
            &[],
            &env,
        )
        .unwrap();
        let updated = std::fs::read_to_string(&zed_cfg).unwrap();
        assert!(updated.contains("// Keep Zed comment"));
        assert!(updated.contains("\"waystone\""));

        let backups = list_agent_backups(&zed_cfg);
        assert!(!backups.is_empty());
        restore_agent_backup(&zed_cfg).unwrap();
        assert_eq!(std::fs::read_to_string(&zed_cfg).unwrap(), original);
    }

    #[test]
    fn toml_inline_table_disconnects_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let codex_cfg = env.user_profile.join(".codex").join("config.toml");
        std::fs::create_dir_all(codex_cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &codex_cfg,
            "mcp_servers = { waystone = { url = \"http://127.0.0.1:41900/mcp\" }, other = { url = \"http://example.com\" } }\n",
        )
        .unwrap();

        disconnect_agent_with_env(AgentKind::Codex, &env).unwrap();
        let after = std::fs::read_to_string(&codex_cfg).unwrap();
        assert!(!after.contains("waystone"));
        assert!(after.contains("other"));
    }

    #[test]
    fn remove_fenced_section_preserves_unclosed_marker_and_crlf() {
        let unclosed = "User header\r\n<!-- waystone:rule:start -->\r\nUser notes below\r\n";
        let kept = remove_fenced_section(unclosed).unwrap();
        assert_eq!(kept, unclosed);

        let crlf_existing = "User header\r\n";
        let upserted = upsert_fenced_section(crlf_existing, "# Waystone Rule\n- Line\n");
        assert!(upserted.contains("\r\n"));
        assert!(!upserted.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn disconnect_returns_error_on_malformed_config_and_heal_reports_failed() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let cursor_cfg = env.user_profile.join(".cursor").join("mcp.json");
        std::fs::create_dir_all(cursor_cfg.parent().unwrap()).unwrap();
        std::fs::write(&cursor_cfg, "{ malformed json").unwrap();

        assert!(disconnect_agent_with_env(AgentKind::Cursor, &env).is_err());

        let mut cfg = AppConfig::default();
        cfg.agent_prefs.insert(
            AgentKind::Cursor.as_str().to_string(),
            AgentPreference {
                connected: Some(true),
                transport: AgentTransport::Http,
                install_router_skill: false,
                guidance_mode: None,
                config_path_override: None,
            },
        );
        let actions = heal_connected_agents_with_env(&cfg, &[], Path::new("waystone"), &env);
        assert!(actions
            .iter()
            .any(|(k, a)| *k == AgentKind::Cursor && matches!(a, HealAction::Failed(_))));
    }

    #[test]
    fn toml_connect_handles_inline_table_and_rejects_non_table_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let cfg = AppConfig::default();
        let codex_cfg = env.user_profile.join(".codex").join("config.toml");
        std::fs::create_dir_all(codex_cfg.parent().unwrap()).unwrap();

        // Non-table `mcp_servers` -> returns Err cleanly (no panic)
        std::fs::write(&codex_cfg, "mcp_servers = \"not-a-table\"\n").unwrap();
        let err = connect_agent_with_env(
            AgentKind::Codex,
            Path::new("waystone"),
            41900,
            AgentTransport::Http,
            &cfg,
            &[],
            &env,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not a TOML table"));

        // Inline table `mcp_servers = { other = ... }` -> inserts `waystone` cleanly (not dropped!)
        std::fs::write(
            &codex_cfg,
            "mcp_servers = { other = { url = \"http://example.com\" } }\n",
        )
        .unwrap();
        connect_agent_with_env(
            AgentKind::Codex,
            Path::new("waystone"),
            41900,
            AgentTransport::Http,
            &cfg,
            &[],
            &env,
        )
        .unwrap();
        assert_eq!(
            detect_connected_transport(&codex_cfg, "mcp_servers", ConfigFormat::Toml),
            Some(AgentTransport::Http)
        );
        let content = std::fs::read_to_string(&codex_cfg).unwrap();
        assert!(content.contains("other"));
        assert!(content.contains("waystone"));
        assert!(content.contains("http://127.0.0.1:41900/mcp"));
    }

    #[test]
    fn disconnect_skips_backup_when_noop_and_respects_other_agent_config_override() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        // Disconnect when `waystone` is absent must NOT create unnecessary backups
        let cursor_cfg = env.user_profile.join(".cursor").join("mcp.json");
        std::fs::create_dir_all(cursor_cfg.parent().unwrap()).unwrap();
        std::fs::write(&cursor_cfg, r#"{ "mcpServers": { "other": { "url": "http://x" } } }"#)
            .unwrap();
        disconnect_agent_with_env(AgentKind::Cursor, &env).unwrap();
        assert!(list_agent_backups(&cursor_cfg).is_empty());

        // Shared router skill (`~/.agents/skills/waystone-gateway/SKILL.md`) between Codex and FreebuffCli:
        // FreebuffCli uses a custom config_path_override. Disconnecting Codex must preserve the shared skill!
        let custom_fb = dir.path().join("custom_freebuff.json");
        let mut cfg = AppConfig::default();
        cfg.agent_prefs.insert(
            AgentKind::FreebuffCli.as_str().into(),
            AgentPreference {
                transport: AgentTransport::Http,
                install_router_skill: true,
                guidance_mode: Some(AgentGuidanceMode::SkillOnly),
                connected: Some(true),
                config_path_override: Some(custom_fb.to_string_lossy().into_owned()),
            },
        );
        connect_agent_with_env(
            AgentKind::Codex,
            Path::new("waystone"),
            41900,
            AgentTransport::Http,
            &cfg,
            &[],
            &env,
        )
        .unwrap();
        connect_agent_with_env(
            AgentKind::FreebuffCli,
            Path::new("waystone"),
            41900,
            AgentTransport::Http,
            &cfg,
            &[],
            &env,
        )
        .unwrap();
        let shared_skill = env
            .user_profile
            .join(".agents")
            .join("skills")
            .join("waystone-gateway")
            .join("SKILL.md");
        assert!(shared_skill.is_file());

        disconnect_agent_with_config_env(AgentKind::Codex, &cfg, &env).unwrap();
        assert!(
            shared_skill.is_file(),
            "Shared router skill must stay intact when FreebuffCli is connected via config_path_override"
        );
    }

    #[test]
    fn upsert_fenced_section_does_not_append_second_block_on_unclosed_start_marker() {
        let unclosed = "User header\n<!-- waystone:rule:start -->\nImportant user notes\n";
        let result = upsert_fenced_section(unclosed, "# Waystone Rule\n- Active MCPs: none\n");
        assert_eq!(result, unclosed);
        assert_eq!(result.matches(WAYSTONE_RULE_START).count(), 1);
        assert_eq!(result.matches(WAYSTONE_RULE_END).count(), 0);
    }
}
