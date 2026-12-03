use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use waystone_core::{AgentKind, AgentStatus, AgentTransport, AppConfig};

#[derive(Debug, Clone)]
pub struct WindowsEnvDirs {
    pub user_profile: PathBuf,
    pub app_data: PathBuf,
    pub local_app_data: PathBuf,
}

impl WindowsEnvDirs {
    pub fn from_system() -> Self {
        #[cfg(windows)]
        {
            let user_profile = waystone_core::home_dir().unwrap_or_else(|| PathBuf::from("."));
            let app_data = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| user_profile.join("AppData").join("Roaming"));
            let local_app_data = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| user_profile.join("AppData").join("Local"));
            Self {
                user_profile,
                app_data,
                local_app_data,
            }
        }
        #[cfg(target_os = "macos")]
        {
            let user_profile = waystone_core::home_dir().unwrap_or_else(|| PathBuf::from("."));
            let app_data = user_profile.join("Library").join("Application Support");
            let local_app_data = user_profile.join("Library").join("Caches");
            Self {
                user_profile,
                app_data,
                local_app_data,
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let user_profile = waystone_core::home_dir().unwrap_or_else(|| PathBuf::from("."));
            let app_data = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| user_profile.join(".config"));
            let local_app_data = std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| user_profile.join(".cache"));
            Self {
                user_profile,
                app_data,
                local_app_data,
            }
        }
    }
}

pub(crate) struct AgentSpec {
    pub config_path: PathBuf,
    pub root_key: &'static str,
    pub is_toml: bool,
    pub router_skill_dir: Option<PathBuf>,
    pub router_plugin_dir: Option<PathBuf>,
}

pub(crate) fn agent_spec(kind: AgentKind, env: &WindowsEnvDirs) -> AgentSpec {
    match kind {
        AgentKind::ClaudeCode => AgentSpec {
            config_path: env.user_profile.join(".claude.json"),
            root_key: "mcpServers",
            is_toml: false,
            router_skill_dir: Some(
                env.user_profile
                    .join(".claude")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_plugin_dir: None,
        },
        AgentKind::ClaudeDesktop => AgentSpec {
            config_path: env.app_data.join("Claude").join("claude_desktop_config.json"),
            root_key: "mcpServers",
            is_toml: false,
            router_skill_dir: None,
            router_plugin_dir: None,
        },
        AgentKind::VsCode => AgentSpec {
            config_path: env.app_data.join("Code").join("User").join("mcp.json"),
            root_key: "servers",
            is_toml: false,
            router_skill_dir: Some(
                env.user_profile
                    .join(".agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_plugin_dir: None,
        },
        AgentKind::Cursor => AgentSpec {
            config_path: env.user_profile.join(".cursor").join("mcp.json"),
            root_key: "mcpServers",
            is_toml: false,
            router_skill_dir: Some(
                env.user_profile
                    .join(".cursor")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_plugin_dir: None,
        },
        AgentKind::Windsurf => AgentSpec {
            config_path: env
                .user_profile
                .join(".codeium")
                .join("windsurf")
                .join("mcp_config.json"),
            root_key: "mcpServers",
            is_toml: false,
            router_skill_dir: None,
            router_plugin_dir: None,
        },
        AgentKind::GeminiCli => AgentSpec {
            config_path: env.user_profile.join(".gemini").join("settings.json"),
            root_key: "mcpServers",
            is_toml: false,
            router_skill_dir: Some(
                env.user_profile
                    .join(".gemini")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_plugin_dir: None,
        },
        AgentKind::Antigravity => AgentSpec {
            config_path: env
                .user_profile
                .join(".gemini")
                .join("config")
                .join("mcp_config.json"),
            root_key: "mcpServers",
            is_toml: false,
            router_skill_dir: Some(
                env.user_profile
                    .join(".gemini")
                    .join("config")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_plugin_dir: Some(
                env.user_profile
                    .join(".gemini")
                    .join("config")
                    .join("plugins")
                    .join("waystone-router"),
            ),
        },
        AgentKind::Codex => AgentSpec {
            config_path: env.user_profile.join(".codex").join("config.toml"),
            root_key: "mcp_servers",
            is_toml: true,
            router_skill_dir: Some(
                env.user_profile
                    .join(".agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_plugin_dir: None,
        },
        AgentKind::Cline => AgentSpec {
            config_path: env
                .app_data
                .join("Code")
                .join("User")
                .join("globalStorage")
                .join("saoudrizwan.claude-dev")
                .join("settings")
                .join("cline_mcp_settings.json"),
            root_key: "mcpServers",
            is_toml: false,
            router_skill_dir: None,
            router_plugin_dir: None,
        },
        AgentKind::Zed => AgentSpec {
            config_path: if cfg!(windows) {
                env.app_data.join("Zed").join("settings.json")
            } else {
                env.user_profile
                    .join(".config")
                    .join("zed")
                    .join("settings.json")
            },
            root_key: "context_servers",
            is_toml: false,
            router_skill_dir: None,
            router_plugin_dir: None,
        },
    }
}

pub fn all_agent_kinds() -> &'static [AgentKind] {
    &[
        AgentKind::ClaudeCode,
        AgentKind::ClaudeDesktop,
        AgentKind::VsCode,
        AgentKind::Cursor,
        AgentKind::Windsurf,
        AgentKind::GeminiCli,
        AgentKind::Antigravity,
        AgentKind::Codex,
        AgentKind::Cline,
        AgentKind::Zed,
    ]
}

pub fn detect_all_agents(config: &AppConfig) -> Vec<AgentStatus> {
    detect_all_agents_with_env(config, &WindowsEnvDirs::from_system(), true)
}

pub fn detect_all_agents_with_env(
    config: &AppConfig,
    env: &WindowsEnvDirs,
    check_path: bool,
) -> Vec<AgentStatus> {
    all_agent_kinds()
        .iter()
        .map(|&kind| detect_one(kind, config, env, check_path))
        .collect()
}

fn detect_one(
    kind: AgentKind,
    config: &AppConfig,
    env: &WindowsEnvDirs,
    check_path: bool,
) -> AgentStatus {
    let spec = agent_spec(kind, env);
    let config_exists = spec.config_path.is_file();

    let (installed, reason) = match kind {
        AgentKind::ClaudeCode => {
            let cli_name = if cfg!(windows) { "claude.exe" } else { "claude" };
            if check_path && which::which("claude").is_ok() {
                (true, format!("Found {cli_name} in PATH"))
            } else if env.user_profile.join(".local").join("bin").join(cli_name).is_file() {
                (true, format!("Found ~/.local/bin/{cli_name}"))
            } else if config_exists || env.user_profile.join(".claude").is_dir() {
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
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::VsCode => {
            if (check_path && which::which("code").is_ok())
                || env.app_data.join("Code").join("User").join("settings.json").is_file()
                || Path::new("/Applications/Visual Studio Code.app").is_dir()
            {
                (true, "Found VS Code installation".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Cursor => {
            if (check_path && which::which("cursor").is_ok())
                || env.local_app_data.join("Programs").join("cursor").is_dir()
                || Path::new("/Applications/Cursor.app").is_dir()
                || env.user_profile.join(".cursor").is_dir()
            {
                (true, "Found Cursor installation".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Windsurf => {
            if env.user_profile.join(".codeium").join("windsurf").is_dir()
                || env.app_data.join("Windsurf").is_dir()
                || Path::new("/Applications/Windsurf.app").is_dir()
            {
                (true, "Found Windsurf installation".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::GeminiCli => {
            if (check_path && which::which("gemini").is_ok())
                || env.user_profile.join(".gemini").join("settings.json").is_file()
            {
                (true, "Found Gemini CLI".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Antigravity => {
            if config_exists
                || (check_path && which::which("antigravity").is_ok())
                || Path::new("/Applications/Antigravity.app").is_dir()
                || env.user_profile.join(".gemini").join("config").is_dir()
                || env.user_profile.join(".gemini").join("antigravity").is_dir()
                || env.user_profile.join(".agents").is_dir()
            {
                (true, "Found Antigravity (~/.gemini/config)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Codex => {
            if (check_path && which::which("codex").is_ok())
                || env.user_profile.join(".codex").is_dir()
            {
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
            if config_exists
                || env.app_data.join("Zed").is_dir()
                || env.user_profile.join(".config").join("zed").is_dir()
                || Path::new("/Applications/Zed.app").is_dir()
            {
                (true, "Found Zed config directory".into())
            } else {
                (false, "Not detected".into())
            }
        }
    };

    let detected_transport =
        detect_connected_transport(&spec.config_path, spec.root_key, spec.is_toml);
    let connected = detected_transport.is_some();
    let transport = detected_transport.unwrap_or_else(|| {
        config
            .agent_prefs
            .get(kind.as_str())
            .map(|p| p.transport)
            .unwrap_or(AgentTransport::Http)
    });
    let endpoint_url = format!("http://127.0.0.1:{}/mcp", config.port);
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
        detection_reason: reason,
        extra: BTreeMap::new(),
    }
}

fn detect_connected_transport(
    path: &Path,
    root_key: &str,
    is_toml: bool,
) -> Option<AgentTransport> {
    let raw_file = std::fs::read_to_string(path).ok()?;
    let raw = raw_file.trim_start_matches('\u{feff}');
    if is_toml {
        let doc = raw.parse::<toml_edit::DocumentMut>().ok()?;
        let ws = doc
            .get(root_key)
            .and_then(|t| t.as_table_like())
            .and_then(|t| t.get("waystone"))?;
        if let Some(tbl) = ws.as_table_like() {
            if tbl.contains_key("command") {
                return Some(AgentTransport::Stdio);
            }
            if tbl.contains_key("url") {
                return Some(AgentTransport::Http);
            }
        }
        return Some(AgentTransport::Http);
    }
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let ws = val
        .get(root_key)
        .and_then(|v| v.as_object())
        .and_then(|m| m.get("waystone"))?;
    if let Some(obj) = ws.as_object() {
        if obj.contains_key("command") {
            return Some(AgentTransport::Stdio);
        }
        if obj.contains_key("url")
            || obj.contains_key("serverUrl")
            || obj.contains_key("httpUrl")
        {
            return Some(AgentTransport::Http);
        }
    }
    Some(AgentTransport::Http)
}
