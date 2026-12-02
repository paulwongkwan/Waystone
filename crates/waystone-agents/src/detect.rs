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
        let user_profile = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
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
}

pub(crate) struct AgentSpec {
    pub config_path: PathBuf,
    pub root_key: &'static str,
    pub is_toml: bool,
    pub supports_http: bool,
    pub router_skill_dir: Option<PathBuf>,
}

pub(crate) fn agent_spec(kind: AgentKind, env: &WindowsEnvDirs) -> AgentSpec {
    match kind {
        AgentKind::ClaudeCode => AgentSpec {
            config_path: env.user_profile.join(".claude.json"),
            root_key: "mcpServers",
            is_toml: false,
            supports_http: true,
            router_skill_dir: Some(
                env.user_profile
                    .join(".claude")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
        },
        AgentKind::ClaudeDesktop => AgentSpec {
            config_path: env.app_data.join("Claude").join("claude_desktop_config.json"),
            root_key: "mcpServers",
            is_toml: false,
            supports_http: false,
            router_skill_dir: None,
        },
        AgentKind::VsCode => AgentSpec {
            config_path: env.app_data.join("Code").join("User").join("mcp.json"),
            root_key: "servers",
            is_toml: false,
            supports_http: true,
            router_skill_dir: Some(
                env.user_profile
                    .join(".agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
        },
        AgentKind::Cursor => AgentSpec {
            config_path: env.user_profile.join(".cursor").join("mcp.json"),
            root_key: "mcpServers",
            is_toml: false,
            supports_http: true,
            router_skill_dir: Some(
                env.user_profile
                    .join(".cursor")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
        },
        AgentKind::Windsurf => AgentSpec {
            config_path: env
                .user_profile
                .join(".codeium")
                .join("windsurf")
                .join("mcp_config.json"),
            root_key: "mcpServers",
            is_toml: false,
            supports_http: true,
            router_skill_dir: None,
        },
        AgentKind::GeminiCli => AgentSpec {
            config_path: env.user_profile.join(".gemini").join("settings.json"),
            root_key: "mcpServers",
            is_toml: false,
            supports_http: true,
            router_skill_dir: Some(
                env.user_profile
                    .join(".gemini")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
        },
        AgentKind::Antigravity => AgentSpec {
            config_path: env
                .user_profile
                .join(".gemini")
                .join("antigravity")
                .join("mcp_config.json"),
            root_key: "mcpServers",
            is_toml: false,
            supports_http: true,
            router_skill_dir: Some(
                env.user_profile
                    .join(".agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
        },
        AgentKind::Codex => AgentSpec {
            config_path: env.user_profile.join(".codex").join("config.toml"),
            root_key: "mcp_servers",
            is_toml: true,
            supports_http: true,
            router_skill_dir: Some(
                env.user_profile
                    .join(".agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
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
            supports_http: false,
            router_skill_dir: None,
        },
        AgentKind::Zed => AgentSpec {
            config_path: env.app_data.join("Zed").join("settings.json"),
            root_key: "context_servers",
            is_toml: false,
            supports_http: false,
            router_skill_dir: None,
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
            if check_path && which::which("claude").is_ok() {
                (true, "Found claude.exe in PATH".into())
            } else if env.user_profile.join(".local").join("bin").join("claude.exe").is_file() {
                (true, "Found ~/.local/bin/claude.exe".into())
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
            {
                (true, "Found Claude Desktop install/config".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::VsCode => {
            if (check_path && which::which("code").is_ok())
                || env.app_data.join("Code").join("User").join("settings.json").is_file()
            {
                (true, "Found VS Code installation".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Cursor => {
            if (check_path && which::which("cursor").is_ok())
                || env.local_app_data.join("Programs").join("cursor").is_dir()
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
            if (check_path && which::which("antigravity").is_ok())
                || env.user_profile.join(".gemini").join("antigravity").is_dir()
                || env.user_profile.join(".agents").is_dir()
            {
                (true, "Found Antigravity / .agents".into())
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
            if config_exists || env.app_data.join("Zed").is_dir() {
                (true, "Found Zed config directory".into())
            } else {
                (false, "Not detected".into())
            }
        }
    };

    let connected = is_waystone_connected(&spec.config_path, spec.root_key, spec.is_toml);
    let pref = config.agent_prefs.get(kind.as_str());
    let transport = pref.map(|p| p.transport).unwrap_or(AgentTransport::Stdio);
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
        supports_http: spec.supports_http,
        router_skill_installed,
        router_skill_supported: spec.router_skill_dir.is_some(),
        detection_reason: reason,
        extra: BTreeMap::new(),
    }
}

fn is_waystone_connected(path: &Path, root_key: &str, is_toml: bool) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    if is_toml {
        let Ok(doc) = raw.parse::<toml_edit::DocumentMut>() else {
            return false;
        };
        return doc
            .get(root_key)
            .and_then(|t| t.as_table_like())
            .map(|t| t.contains_key("waystone"))
            .unwrap_or(false);
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    val.get(root_key)
        .and_then(|v| v.as_object())
        .map(|m| m.contains_key("waystone"))
        .unwrap_or(false)
}
