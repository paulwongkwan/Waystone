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

#[derive(Debug, Clone)]
pub(crate) enum RouterRuleTarget {
    /// Isolated Antigravity plugin dir (`plugin.json` + `rules/AGENTS.md`)
    AntigravityPlugin { plugin_dir: PathBuf },
    /// Dedicated standalone markdown rule file (Claude Code, Cline)
    StandaloneFile { path: PathBuf },
    /// Dedicated VS Code / Copilot instructions file (`applyTo: "**"` frontmatter)
    CopilotInstructions { path: PathBuf },
    /// Dedicated Kiro steering file (`inclusion: always` frontmatter)
    KiroSteering { path: PathBuf },
    /// Non-destructive fenced block inside a shared global rules file (Gemini CLI, Codex, Windsurf, etc.)
    FencedSection { path: PathBuf },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigFormat {
    Json,
    Toml,
    Yaml,
}

pub(crate) struct AgentSpec {
    pub config_path: PathBuf,
    pub root_key: &'static str,
    pub format: ConfigFormat,
    pub router_skill_dir: Option<PathBuf>,
    pub router_rule_target: Option<RouterRuleTarget>,
}

fn resolve_hermes_home(env: &WindowsEnvDirs) -> PathBuf {
    #[cfg(windows)]
    {
        let primary = env.local_app_data.join("hermes");
        let fallback = env.user_profile.join(".hermes");
        if !primary.exists() && fallback.exists() {
            fallback
        } else {
            primary
        }
    }
    #[cfg(not(windows))]
    {
        env.user_profile.join(".hermes")
    }
}

/// Resolves Pi Agent's active global context file under `~/.pi/agent/`
/// (`AGENTS.override.md` > `AGENTS.md`/`AGENTS.MD` > `CLAUDE.md`/`CLAUDE.MD` > `AGENTS.md`).
fn resolve_pi_rule_path(agent_dir: &Path) -> PathBuf {
    let mut override_match: Option<(bool, PathBuf)> = None;
    let mut agents_match: Option<(bool, PathBuf)> = None;
    let mut claude_match: Option<(bool, PathBuf)> = None;

    if let Ok(entries) = std::fs::read_dir(agent_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.eq_ignore_ascii_case("AGENTS.override.md") {
                let exact = name == "AGENTS.override.md";
                if override_match
                    .as_ref()
                    .is_none_or(|(was_exact, _)| !*was_exact && exact)
                {
                    override_match = Some((exact, path));
                }
            } else if name.eq_ignore_ascii_case("AGENTS.md") {
                let exact = name == "AGENTS.md";
                if agents_match
                    .as_ref()
                    .is_none_or(|(was_exact, _)| !*was_exact && exact)
                {
                    agents_match = Some((exact, path));
                }
            } else if name.eq_ignore_ascii_case("CLAUDE.md") {
                let exact = name == "CLAUDE.md";
                if claude_match
                    .as_ref()
                    .is_none_or(|(was_exact, _)| !*was_exact && exact)
                {
                    claude_match = Some((exact, path));
                }
            }
        }
    }

    override_match
        .map(|(_, p)| p)
        .or_else(|| agents_match.map(|(_, p)| p))
        .or_else(|| claude_match.map(|(_, p)| p))
        .unwrap_or_else(|| agent_dir.join("AGENTS.md"))
}

/// Resolves Freebuff's single active global user knowledge file (`~/.AGENTS.md`
/// priority 1, `~/.CLAUDE.md` priority 2 fallback, case-insensitive).
/// If `~/.CLAUDE.md` already exists without `~/.AGENTS.md`, we target it so
/// Waystone does not create `~/.AGENTS.md` and shadow the user's file.
fn resolve_freebuff_rule_path(home: &Path) -> PathBuf {
    let mut agents_match: Option<(bool, PathBuf)> = None;
    let mut claude_match: Option<(bool, PathBuf)> = None;

    if let Ok(entries) = std::fs::read_dir(home) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some(rest) = name.strip_prefix('.') else {
                continue;
            };
            if rest.eq_ignore_ascii_case("AGENTS.md") {
                let exact = name == ".AGENTS.md";
                if agents_match.as_ref().is_none_or(|(was_exact, _)| !*was_exact && exact) {
                    agents_match = Some((exact, path));
                }
            } else if rest.eq_ignore_ascii_case("CLAUDE.md") {
                let exact = name == ".CLAUDE.md";
                if claude_match.as_ref().is_none_or(|(was_exact, _)| !*was_exact && exact) {
                    claude_match = Some((exact, path));
                }
            }
        }
    }

    agents_match
        .map(|(_, p)| p)
        .or_else(|| claude_match.map(|(_, p)| p))
        .unwrap_or_else(|| home.join(".AGENTS.md"))
}

pub(crate) fn agent_spec(kind: AgentKind, env: &WindowsEnvDirs) -> AgentSpec {
    match kind {
        AgentKind::ClaudeCode => AgentSpec {
            config_path: env.user_profile.join(".claude.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".claude")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::StandaloneFile {
                path: env
                    .user_profile
                    .join(".claude")
                    .join("rules")
                    .join("waystone-gateway.md"),
            }),
        },
        AgentKind::ClaudeDesktop => AgentSpec {
            config_path: env.app_data.join("Claude").join("claude_desktop_config.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: None,
            router_rule_target: None,
        },
        AgentKind::VsCode => AgentSpec {
            config_path: env.app_data.join("Code").join("User").join("mcp.json"),
            root_key: "servers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::CopilotInstructions {
                path: env
                    .user_profile
                    .join(".copilot")
                    .join("instructions")
                    .join("waystone-gateway.instructions.md"),
            }),
        },
        AgentKind::Cursor => AgentSpec {
            config_path: env.user_profile.join(".cursor").join("mcp.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".cursor")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: None,
        },
        AgentKind::Windsurf => AgentSpec {
            config_path: env
                .user_profile
                .join(".codeium")
                .join("windsurf")
                .join("mcp_config.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: None,
            router_rule_target: Some(RouterRuleTarget::FencedSection {
                path: env
                    .user_profile
                    .join(".codeium")
                    .join("windsurf")
                    .join("memories")
                    .join("global_rules.md"),
            }),
        },
        AgentKind::GeminiCli => AgentSpec {
            config_path: env.user_profile.join(".gemini").join("settings.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".gemini")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::FencedSection {
                path: env.user_profile.join(".gemini").join("GEMINI.md"),
            }),
        },
        AgentKind::Antigravity => AgentSpec {
            config_path: env
                .user_profile
                .join(".gemini")
                .join("config")
                .join("mcp_config.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".gemini")
                    .join("config")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::AntigravityPlugin {
                plugin_dir: env
                    .user_profile
                    .join(".gemini")
                    .join("config")
                    .join("plugins")
                    .join("waystone-router"),
            }),
        },
        AgentKind::Codex => AgentSpec {
            config_path: env.user_profile.join(".codex").join("config.toml"),
            root_key: "mcp_servers",
            format: ConfigFormat::Toml,
            router_skill_dir: Some(
                env.user_profile
                    .join(".agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::FencedSection {
                path: env.user_profile.join(".codex").join("AGENTS.md"),
            }),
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
            format: ConfigFormat::Json,
            router_skill_dir: None,
            router_rule_target: Some(RouterRuleTarget::StandaloneFile {
                path: env
                    .user_profile
                    .join("Documents")
                    .join("Cline")
                    .join("Rules")
                    .join("waystone-gateway.md"),
            }),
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
            format: ConfigFormat::Json,
            router_skill_dir: None,
            router_rule_target: None,
        },
        AgentKind::OpenCode => AgentSpec {
            config_path: env
                .user_profile
                .join(".config")
                .join("opencode")
                .join("opencode.json"),
            root_key: "mcp",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".config")
                    .join("opencode")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::FencedSection {
                path: env
                    .user_profile
                    .join(".config")
                    .join("opencode")
                    .join("AGENTS.md"),
            }),
        },
        AgentKind::QwenCode => AgentSpec {
            config_path: env.user_profile.join(".qwen").join("settings.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".qwen")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::FencedSection {
                path: env.user_profile.join(".qwen").join("QWEN.md"),
            }),
        },
        AgentKind::CopilotCli => AgentSpec {
            config_path: env.user_profile.join(".copilot").join("mcp-config.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".copilot")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::CopilotInstructions {
                path: env
                    .user_profile
                    .join(".copilot")
                    .join("instructions")
                    .join("waystone-gateway.instructions.md"),
            }),
        },
        AgentKind::RooCode => AgentSpec {
            config_path: env
                .app_data
                .join("Code")
                .join("User")
                .join("globalStorage")
                .join("rooveterinaryinc.roo-cline")
                .join("settings")
                .join("mcp_settings.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".roo")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::StandaloneFile {
                path: env
                    .user_profile
                    .join(".roo")
                    .join("rules")
                    .join("waystone-gateway.md"),
            }),
        },
        AgentKind::Kiro => AgentSpec {
            config_path: env.user_profile.join(".kiro").join("settings").join("mcp.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".kiro")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::KiroSteering {
                path: env
                    .user_profile
                    .join(".kiro")
                    .join("steering")
                    .join("waystone-gateway.md"),
            }),
        },
        AgentKind::Amp => AgentSpec {
            config_path: env
                .user_profile
                .join(".config")
                .join("amp")
                .join("settings.json"),
            root_key: "amp.mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".config")
                    .join("agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::FencedSection {
                path: env.user_profile.join(".config").join("amp").join("AGENTS.md"),
            }),
        },
        AgentKind::LmStudio => AgentSpec {
            config_path: env.user_profile.join(".lmstudio").join("mcp.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: None,
            router_rule_target: None,
        },
        AgentKind::FreebuffCli | AgentKind::FreebuffDesktop => AgentSpec {
            config_path: env.user_profile.join(".agents").join("mcp.json"),
            root_key: "mcpServers",
            format: ConfigFormat::Json,
            router_skill_dir: Some(
                env.user_profile
                    .join(".agents")
                    .join("skills")
                    .join("waystone-gateway"),
            ),
            router_rule_target: Some(RouterRuleTarget::FencedSection {
                path: resolve_freebuff_rule_path(&env.user_profile),
            }),
        },
        AgentKind::Hermes => {
            let hermes_home = resolve_hermes_home(env);
            AgentSpec {
                config_path: hermes_home.join("config.yaml"),
                root_key: "mcp_servers",
                format: ConfigFormat::Yaml,
                router_skill_dir: Some(hermes_home.join("skills").join("waystone-gateway")),
                router_rule_target: Some(RouterRuleTarget::FencedSection {
                    path: hermes_home.join("SOUL.md"),
                }),
            }
        }
        AgentKind::PiAgent => {
            let pi_agent_dir = env.user_profile.join(".pi").join("agent");
            AgentSpec {
                config_path: pi_agent_dir.join("mcp.json"),
                root_key: "mcpServers",
                format: ConfigFormat::Json,
                router_skill_dir: Some(pi_agent_dir.join("skills").join("waystone-gateway")),
                router_rule_target: Some(RouterRuleTarget::FencedSection {
                    path: resolve_pi_rule_path(&pi_agent_dir),
                }),
            }
        }
    }
}

pub fn all_agent_kinds() -> &'static [AgentKind] {
    &[
        AgentKind::Amp,             // "Amp (Sourcegraph)"
        AgentKind::Antigravity,     // "Antigravity"
        AgentKind::ClaudeCode,      // "Claude Code (CLI)"
        AgentKind::ClaudeDesktop,   // "Claude Desktop"
        AgentKind::Cline,           // "Cline (VS Code)"
        AgentKind::Cursor,          // "Cursor"
        AgentKind::FreebuffCli,     // "Freebuff CLI"
        AgentKind::FreebuffDesktop, // "Freebuff Desktop"
        AgentKind::GeminiCli,       // "Gemini CLI"
        AgentKind::CopilotCli,      // "GitHub Copilot CLI"
        AgentKind::Hermes,          // "Hermes"
        AgentKind::Kiro,            // "Kiro (AWS)"
        AgentKind::LmStudio,        // "LM Studio"
        AgentKind::Codex,           // "OpenAI Codex CLI"
        AgentKind::OpenCode,        // "OpenCode"
        AgentKind::PiAgent,         // "Pi Agent"
        AgentKind::QwenCode,        // "Qwen Code (CLI)"
        AgentKind::RooCode,         // "Roo Code (VS Code)"
        AgentKind::VsCode,          // "VS Code (Copilot MCP)"
        AgentKind::Windsurf,        // "Windsurf"
        AgentKind::Zed,             // "Zed"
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
    let mut statuses: Vec<AgentStatus> = all_agent_kinds()
        .iter()
        .map(|&kind| detect_one(kind, config, env, check_path))
        .collect();
    statuses.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.kind.as_str().cmp(b.kind.as_str()))
    });
    statuses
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
            if (check_path && which::which("windsurf").is_ok())
                || env.user_profile.join(".codeium").join("windsurf").is_dir()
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
                || (check_path
                    && (which::which("zed").is_ok() || which::which("zeditor").is_ok()))
                || env.app_data.join("Zed").is_dir()
                || env.user_profile.join(".config").join("zed").is_dir()
                || Path::new("/Applications/Zed.app").is_dir()
            {
                (true, "Found Zed config directory".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::OpenCode => {
            if (check_path && which::which("opencode").is_ok())
                || config_exists
                || env.user_profile.join(".config").join("opencode").is_dir()
            {
                (true, "Found OpenCode (~/.config/opencode)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::QwenCode => {
            if (check_path && which::which("qwen").is_ok())
                || config_exists
                || env.user_profile.join(".qwen").is_dir()
            {
                (true, "Found Qwen Code (~/.qwen)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::CopilotCli => {
            if (check_path && which::which("copilot").is_ok())
                || config_exists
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
            if (check_path && (which::which("kiro").is_ok() || which::which("kiro-cli").is_ok()))
                || config_exists
                || env.user_profile.join(".kiro").is_dir()
                || Path::new("/Applications/Kiro.app").is_dir()
            {
                (true, "Found Kiro (~/.kiro)".into())
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::Amp => {
            if (check_path && which::which("amp").is_ok())
                || config_exists
                || env.user_profile.join(".config").join("amp").is_dir()
            {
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
            } else {
                (false, "Not detected".into())
            }
        }
        AgentKind::FreebuffCli => {
            let cli_bin = if cfg!(windows) {
                "freebuff.exe"
            } else {
                "freebuff"
            };
            let manicode_dir = env.user_profile.join(".config").join("manicode");
            if (check_path && which::which("freebuff").is_ok())
                || manicode_dir.join(cli_bin).is_file()
                || manicode_dir.join("freebuff-metadata.json").is_file()
                || env.app_data.join("npm").join("freebuff.cmd").is_file()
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
                || env
                    .user_profile
                    .join(".config")
                    .join("freebuff-desktop")
                    .is_dir()
                || env.app_data.join("Freebuff").is_dir()
                || Path::new("/Applications/Freebuff.app").is_dir()
            {
                (
                    true,
                    "Found Freebuff Desktop (~/.config/freebuff-desktop)".into(),
                )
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
            if (check_path && which::which("hermes").is_ok())
                || hermes_home.join("bin").join(cli_bin).is_file()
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
            let pi_agent_dir = env.user_profile.join(".pi").join("agent");
            if (check_path && which::which("pi").is_ok())
                || pi_agent_dir.is_dir()
                || pi_agent_dir.join("settings.json").is_file()
                || pi_agent_dir.join("mcp.json").is_file()
                || env.app_data.join("npm").join("pi.cmd").is_file()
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
            if let Some(tbl) = ws.as_table_like() {
                if tbl.contains_key("command") {
                    return Some(AgentTransport::Stdio);
                }
                if tbl.contains_key("url") {
                    return Some(AgentTransport::Http);
                }
            }
            Some(AgentTransport::Http)
        }
        ConfigFormat::Json => {
            let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
            let ws = val
                .get(root_key)
                .and_then(|v| v.as_object())
                .and_then(|m| {
                    m.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                        .map(|(_, v)| v)
                })?;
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
}
