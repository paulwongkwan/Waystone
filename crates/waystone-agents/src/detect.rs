use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use waystone_core::{AgentKind, AgentStatus, AgentTransport, AppConfig};

use crate::jsonc::parse_jsonc;
use crate::registry::{
    agent_spec_with_config, descriptor_for, resolve_claude_config_dir, resolve_codex_home,
    resolve_hermes_home, resolve_opencode_dir, resolve_pi_agent_dir, xdg_config_dir,
    AGENT_REGISTRY,
};
pub(crate) use crate::registry::{ConfigFormat, RouterRuleTarget};
pub use crate::registry::WindowsEnvDirs;

pub fn all_agent_kinds() -> Vec<AgentKind> {
    AGENT_REGISTRY.iter().map(|d| d.kind).collect()
}

pub fn detect_all_agents(config: &AppConfig) -> Vec<AgentStatus> {
    detect_all_agents_with_env(config, &WindowsEnvDirs::from_system(), true)
}

pub fn detect_all_agents_with_env(
    config: &AppConfig,
    env: &WindowsEnvDirs,
    check_path: bool,
) -> Vec<AgentStatus> {
    let mut statuses: Vec<AgentStatus> = all_agent_kinds()
        .into_iter()
        .map(|kind| detect_one(kind, config, env, check_path))
        .collect();
    statuses.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.kind.as_str().cmp(b.kind.as_str()))
    });
    statuses
}

fn any_cli_installed(bins: &[&str], env: &WindowsEnvDirs, check_path: bool) -> Option<String> {
    for &bin in bins {
        if check_path && which::which(bin).is_ok() {
            let exe = if cfg!(windows) {
                format!("{bin}.exe")
            } else {
                bin.to_string()
            };
            return Some(format!("Found {exe} in PATH"));
        }
        let local_name = if cfg!(windows) {
            format!("{bin}.exe")
        } else {
            bin.to_string()
        };
        if env
            .user_profile
            .join(".local")
            .join("bin")
            .join(&local_name)
            .is_file()
        {
            return Some(format!("Found ~/.local/bin/{local_name}"));
        }
        #[cfg(windows)]
        if env
            .app_data
            .join("npm")
            .join(format!("{bin}.cmd"))
            .is_file()
        {
            return Some(format!("Found %APPDATA%\\npm\\{bin}.cmd"));
        }
    }
    None
}

fn any_linux_desktop_or_flatpak(
    desktop_files: &[&str],
    flatpak_ids: &[&str],
    env: &WindowsEnvDirs,
) -> Option<String> {
    for &df in desktop_files {
        if env
            .user_profile
            .join(".local")
            .join("share")
            .join("applications")
            .join(df)
            .is_file()
            || Path::new("/usr/share/applications").join(df).is_file()
            || Path::new("/var/lib/flatpak/exports/share/applications")
                .join(df)
                .is_file()
        {
            return Some(format!("Found desktop entry {df}"));
        }
    }
    for &fid in flatpak_ids {
        if env
            .user_profile
            .join(".var")
            .join("app")
            .join(fid)
            .is_dir()
        {
            return Some(format!("Found Flatpak app {fid}"));
        }
    }
    None
}

fn detect_one(
    kind: AgentKind,
    config: &AppConfig,
    env: &WindowsEnvDirs,
    check_path: bool,
) -> AgentStatus {
    let spec = agent_spec_with_config(kind, config, env);
    let desc = descriptor_for(kind);
    let config_exists = spec.config_path.is_file();

    let (installed, reason) = match kind {
        AgentKind::ClaudeCode => {
            let claude_dir = resolve_claude_config_dir(env);
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if config_exists || claude_dir.is_dir() {
                (true, "Found ~/.claude config".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::ClaudeDesktop => {
            if config_exists
                || env.app_data.join("Claude").is_dir()
                || env.local_app_data.join("AnthropicClaude").is_dir()
                || Path::new("/Applications/Claude.app").is_dir()
            {
                (true, "Found Claude Desktop install/config".into())
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::VsCode => {
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if env.app_data.join("Code").join("User").join("settings.json").is_file()
                || env
                    .app_data
                    .join("Code - Insiders")
                    .join("User")
                    .join("settings.json")
                    .is_file()
                || env
                    .app_data
                    .join("VSCodium")
                    .join("User")
                    .join("settings.json")
                    .is_file()
                || Path::new("/Applications/Visual Studio Code.app").is_dir()
                || Path::new("/Applications/Visual Studio Code - Insiders.app").is_dir()
                || Path::new("/Applications/VSCodium.app").is_dir()
            {
                (true, "Found VS Code installation".into())
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Cursor => {
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if env.local_app_data.join("Programs").join("cursor").is_dir()
                || Path::new("/Applications/Cursor.app").is_dir()
                || env.user_profile.join(".cursor").is_dir()
                || config_exists
            {
                (true, "Found Cursor installation".into())
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Windsurf => {
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if env.user_profile.join(".codeium").join("windsurf").is_dir()
                || env.app_data.join("Windsurf").is_dir()
                || Path::new("/Applications/Windsurf.app").is_dir()
                || config_exists
            {
                (true, "Found Windsurf installation".into())
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::GeminiCli => {
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if config_exists || env.user_profile.join(".gemini").join("settings.json").is_file() {
                (true, "Found Gemini CLI".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Antigravity => {
            if config_exists {
                (true, "Found Antigravity MCP config".into())
            } else if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if Path::new("/Applications/Antigravity.app").is_dir()
                || env.user_profile.join(".gemini").join("config").is_dir()
                || env.user_profile.join(".gemini").join("antigravity").is_dir()
            {
                (true, "Found Antigravity (~/.gemini/config)".into())
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Codex => {
            let codex_home = resolve_codex_home(env);
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if config_exists || codex_home.is_dir() {
                (true, "Found OpenAI Codex CLI".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Cline => {
            let ext_dir = env
                .app_data
                .join("Code")
                .join("User")
                .join("globalStorage")
                .join("saoudrizwan.claude-dev");
            if config_exists || ext_dir.is_dir() {
                (true, "Found Cline VS Code extension".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Zed => {
            if config_exists {
                (true, "Found Zed config".into())
            } else if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if env.app_data.join("Zed").is_dir()
                || xdg_config_dir(env).join("zed").is_dir()
                || Path::new("/Applications/Zed.app").is_dir()
            {
                (true, "Found Zed config directory".into())
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::OpenCode => {
            let opencode_dir = resolve_opencode_dir(env);
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if config_exists || opencode_dir.is_dir() {
                (true, "Found OpenCode (~/.config/opencode)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::QwenCode => {
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if config_exists || env.user_profile.join(".qwen").is_dir() {
                (true, "Found Qwen Code (~/.qwen)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::CopilotCli => {
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if config_exists
                || env
                    .user_profile
                    .join(".copilot")
                    .join("config.json")
                    .is_file()
            {
                (true, "Found GitHub Copilot CLI (~/.copilot)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::RooCode => {
            let ext_dir = env
                .app_data
                .join("Code")
                .join("User")
                .join("globalStorage")
                .join("rooveterinaryinc.roo-cline");
            if config_exists || ext_dir.is_dir() || env.user_profile.join(".roo").is_dir() {
                (true, "Found Roo Code VS Code extension".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Kiro => {
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if config_exists
                || env.user_profile.join(".kiro").is_dir()
                || Path::new("/Applications/Kiro.app").is_dir()
            {
                (true, "Found Kiro (~/.kiro)".into())
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Amp => {
            let amp_dir = xdg_config_dir(env).join("amp");
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if config_exists || amp_dir.is_dir() {
                (true, "Found Amp (~/.config/amp)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::LmStudio => {
            if config_exists
                || env.user_profile.join(".lmstudio").is_dir()
                || Path::new("/Applications/LM Studio.app").is_dir()
            {
                (true, "Found LM Studio (~/.lmstudio)".into())
            } else if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::FreebuffCli => {
            let manicode_dir = xdg_config_dir(env).join("manicode");
            let cli_bin = if cfg!(windows) {
                "freebuff.exe"
            } else {
                "freebuff"
            };
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if manicode_dir.join(cli_bin).is_file()
                || manicode_dir.join("freebuff-metadata.json").is_file()
            {
                (true, "Found Freebuff CLI (~/.config/manicode)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::FreebuffDesktop => {
            if env
                .local_app_data
                .join("Programs")
                .join("@codebufffreebuff-desktop")
                .join("Freebuff.exe")
                .is_file()
                || xdg_config_dir(env).join("freebuff-desktop").is_dir()
                || env.app_data.join("Freebuff").is_dir()
                || Path::new("/Applications/Freebuff.app").is_dir()
            {
                (
                    true,
                    "Found Freebuff Desktop (~/.config/freebuff-desktop)".into(),
                )
            } else if let Some(r) =
                any_linux_desktop_or_flatpak(desc.desktop_files, desc.flatpak_ids, env)
            {
                (true, r)
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Hermes => {
            let hermes_home = resolve_hermes_home(env);
            let cli_bin = if cfg!(windows) {
                "hermes.exe"
            } else {
                "hermes"
            };
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if hermes_home.join("bin").join(cli_bin).is_file()
                || hermes_home.join("config.yaml").is_file()
                || hermes_home.is_dir()
                || env
                    .app_data
                    .join("hermes")
                    .join("desktop-installation.json")
                    .is_file()
            {
                let reason = if hermes_home == env.user_profile.join(".hermes") {
                    "Found Hermes (~/.hermes)"
                } else {
                    "Found Hermes (%LOCALAPPDATA%\\hermes)"
                };
                (true, reason.into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::PiAgent => {
            let pi_agent_dir = resolve_pi_agent_dir(env);
            if let Some(r) = any_cli_installed(desc.cli_bins, env, check_path) {
                (true, r)
            } else if pi_agent_dir.is_dir()
                || pi_agent_dir.join("settings.json").is_file()
                || pi_agent_dir.join("mcp.json").is_file()
            {
                (true, "Found Pi Agent (~/.pi/agent)".into())
            } else {
                (false, "Not detected".into())
            }
        }
    };

    let detected_transport =
        detect_connected_transport(&spec.config_path, spec.root_key, spec.format);
    let connected = detected_transport.is_some();
    let transport = detected_transport.unwrap_or_else(|| {
        config
            .agent_prefs
            .get(kind.as_str())
            .map(|p| p.transport)
            .unwrap_or(AgentTransport::Http)
    });
    let endpoint_url = format!("http://127.0.0.1:{}/mcp", config.effective_port());
    let fallback_bin = if cfg!(windows) {
        "waystone.exe"
    } else {
        "waystone"
    };
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(fallback_bin));
    let stdio_command = format!("{} stdio", exe.display());
    let router_skill_installed = spec
        .router_skill_dir
        .as_ref()
        .map(|d| d.join("SKILL.md").is_file())
        .unwrap_or(false);
    let router_rule_installed = spec
        .router_rule_target
        .as_ref()
        .map(|t| match t {
            RouterRuleTarget::AntigravityPlugin { plugin_dir } => {
                plugin_dir.join("rules").join("AGENTS.md").is_file()
            }
            RouterRuleTarget::StandaloneFile { path }
            | RouterRuleTarget::CopilotInstructions { path }
            | RouterRuleTarget::KiroSteering { path } => path.is_file(),
            RouterRuleTarget::FencedSection { path } => std::fs::read_to_string(path)
                .map(|s| s.contains(crate::inject::WAYSTONE_RULE_START))
                .unwrap_or(false),
        })
        .unwrap_or(false);

    AgentStatus {
        kind,
        display_name: kind.display_name().to_string(),
        installed,
        connected,
        config_path: spec.config_path.to_string_lossy().into_owned(),
        config_exists,
        transport,
        endpoint_url,
        stdio_command,
        router_skill_installed,
        router_skill_supported: spec.router_skill_dir.is_some(),
        router_rule_installed,
        router_rule_supported: spec.router_rule_target.is_some(),
        guidance_mode: config.effective_guidance_mode(kind),
        detection_reason: reason,
        extra: BTreeMap::new(),
    }
}

pub(crate) fn detect_connected_transport(
    path: &Path,
    root_key: &str,
    format: ConfigFormat,
) -> Option<AgentTransport> {
    let raw_file = std::fs::read_to_string(path).ok()?;
    let raw = raw_file.trim_start_matches('\u{feff}');
    match format {
        ConfigFormat::Toml => {
            let doc = raw.parse::<toml_edit::DocumentMut>().ok()?;
            let ws = doc
                .get(root_key)
                .and_then(|t| t.as_table_like())
                .and_then(|t| {
                    t.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                        .map(|(_, v)| v)
                })?;
            let tbl = ws.as_table_like()?;
            if tbl.get("disabled").and_then(|v| v.as_bool()) == Some(true)
                || tbl.get("enabled").and_then(|v| v.as_bool()) == Some(false)
            {
                return None;
            }
            if tbl.contains_key("command") {
                return Some(AgentTransport::Stdio);
            }
            if tbl.contains_key("url") {
                return Some(AgentTransport::Http);
            }
            Some(AgentTransport::Http)
        }
        ConfigFormat::Json => {
            let val = parse_jsonc(raw).ok()?;
            let ws = val
                .get(root_key)
                .and_then(|v| v.as_object())
                .and_then(|m| {
                    m.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                        .map(|(_, v)| v)
                })?;
            let obj = ws.as_object()?;
            if obj.get("disabled").and_then(|v| v.as_bool()) == Some(true)
                || obj.get("enabled").and_then(|v| v.as_bool()) == Some(false)
            {
                return None;
            }
            if obj.contains_key("command") {
                return Some(AgentTransport::Stdio);
            }
            if obj.contains_key("url")
                || obj.contains_key("serverUrl")
                || obj.contains_key("httpUrl")
            {
                return Some(AgentTransport::Http);
            }
            Some(AgentTransport::Http)
        }
        ConfigFormat::Yaml => {
            let val = serde_yaml::from_str::<serde_yaml::Value>(raw).ok()?;
            let servers = val
                .as_mapping()?
                .get(serde_yaml::Value::String(root_key.to_string()))?
                .as_mapping()?;
            let ws = servers.iter().find_map(|(k, v)| {
                k.as_str()
                    .filter(|s| s.eq_ignore_ascii_case("waystone"))
                    .map(|_| v)
            })?;
            let entry = ws.as_mapping()?;
            if entry
                .get(serde_yaml::Value::String("enabled".into()))
                .and_then(|v| v.as_bool())
                == Some(false)
                || entry
                    .get(serde_yaml::Value::String("disabled".into()))
                    .and_then(|v| v.as_bool())
                    == Some(true)
            {
                return None;
            }
            let has_non_null = |key: &str| {
                entry
                    .get(serde_yaml::Value::String(key.into()))
                    .is_some_and(|v| !v.is_null())
            };
            if has_non_null("command") {
                return Some(AgentTransport::Stdio);
            }
            if has_non_null("url") {
                return Some(AgentTransport::Http);
            }
            Some(AgentTransport::Http)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_all_agents_returns_all_clients_sorted_alphabetically() {
        let dir = tempfile::tempdir().unwrap();
        let env = WindowsEnvDirs {
            user_profile: dir.path().join("home"),
            app_data: dir.path().join("roaming"),
            local_app_data: dir.path().join("local"),
        };
        let cfg = AppConfig::default();
        let statuses = detect_all_agents_with_env(&cfg, &env, false);

        assert_eq!(statuses.len(), 21);
        let names: Vec<String> = statuses.iter().map(|s| s.display_name.clone()).collect();
        let mut expected = names.clone();
        expected.sort_by_key(|n| n.to_lowercase());
        assert_eq!(names, expected);
    }

    #[test]
    fn antigravity_does_not_false_positive_on_dot_agents_dir() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".agents")).unwrap();
        let env = WindowsEnvDirs {
            user_profile: home,
            app_data: dir.path().join("roaming"),
            local_app_data: dir.path().join("local"),
        };
        let cfg = AppConfig::default();
        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        let ag = statuses
            .iter()
            .find(|s| s.kind == AgentKind::Antigravity)
            .unwrap();
        assert!(!ag.installed);
    }

    #[test]
    fn config_path_override_and_disabled_flag_respected() {
        let dir = tempfile::tempdir().unwrap();
        let custom_cfg = dir.path().join("custom_cursor.json");
        std::fs::write(
            &custom_cfg,
            r#"{ "mcpServers": { "waystone": { "url": "http://127.0.0.1:41900/mcp", "disabled": true } } }"#,
        )
        .unwrap();
        let env = WindowsEnvDirs {
            user_profile: dir.path().join("home"),
            app_data: dir.path().join("roaming"),
            local_app_data: dir.path().join("local"),
        };
        let mut cfg = AppConfig::default();
        cfg.agent_prefs.insert(
            AgentKind::Cursor.as_str().to_string(),
            waystone_core::AgentPreference {
                connected: Some(true),
                transport: AgentTransport::Http,
                install_router_skill: false,
                guidance_mode: None,
                config_path_override: Some(custom_cfg.to_string_lossy().into_owned()),
            },
        );
        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        let cursor = statuses.iter().find(|s| s.kind == AgentKind::Cursor).unwrap();
        assert!(cursor.installed);
        assert!(cursor.config_exists);
        assert!(!cursor.connected);
    }

    #[test]
    fn detect_connected_transport_returns_none_for_null_or_non_table_entries() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("mcp.json");
        std::fs::write(&json_path, r#"{ "mcpServers": { "waystone": null } }"#).unwrap();
        assert_eq!(
            detect_connected_transport(&json_path, "mcpServers", ConfigFormat::Json),
            None
        );

        std::fs::write(&json_path, r#"{ "mcpServers": { "waystone": false } }"#).unwrap();
        assert_eq!(
            detect_connected_transport(&json_path, "mcpServers", ConfigFormat::Json),
            None
        );

        let toml_path = dir.path().join("config.toml");
        std::fs::write(&toml_path, "[mcp_servers]\nwaystone = false\n").unwrap();
        assert_eq!(
            detect_connected_transport(&toml_path, "mcp_servers", ConfigFormat::Toml),
            None
        );

        std::fs::write(&toml_path, "[mcp_servers]\nwaystone = \"disabled\"\n").unwrap();
        assert_eq!(
            detect_connected_transport(&toml_path, "mcp_servers", ConfigFormat::Toml),
            None
        );
    }
}
