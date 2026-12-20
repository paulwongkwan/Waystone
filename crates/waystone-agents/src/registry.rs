use std::path::{Path, PathBuf};
use waystone_core::{AgentKind, AppConfig};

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
    /// Dedicated standalone markdown rule file (Claude Code, Cline, Roo Code)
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

/// Declarative descriptor for each supported AI client in the registry table.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentDescriptor {
    pub kind: AgentKind,
    pub root_key: &'static str,
    pub format: ConfigFormat,
    pub cli_bins: &'static [&'static str],
    pub desktop_files: &'static [&'static str],
    pub flatpak_ids: &'static [&'static str],
}

pub(crate) const AGENT_REGISTRY: &[AgentDescriptor] = &[
    AgentDescriptor {
        kind: AgentKind::Amp,
        root_key: "amp.mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["amp"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::Antigravity,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["antigravity"],
        desktop_files: &["antigravity.desktop"],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::ClaudeCode,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["claude"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::ClaudeDesktop,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &[],
        desktop_files: &["claude-desktop.desktop", "claude.desktop"],
        flatpak_ids: &["com.anthropic.claude"],
    },
    AgentDescriptor {
        kind: AgentKind::Cline,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &[],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::Cursor,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["cursor"],
        desktop_files: &["cursor.desktop"],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::FreebuffCli,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["freebuff"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::FreebuffDesktop,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &[],
        desktop_files: &["freebuff.desktop", "freebuff-desktop.desktop"],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::GeminiCli,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["gemini"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::CopilotCli,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["copilot"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::Hermes,
        root_key: "mcp_servers",
        format: ConfigFormat::Yaml,
        cli_bins: &["hermes"],
        desktop_files: &["hermes.desktop"],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::Kiro,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["kiro", "kiro-cli"],
        desktop_files: &["kiro.desktop"],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::LmStudio,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["lms"],
        desktop_files: &["lm-studio.desktop", "lmstudio.desktop"],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::Codex,
        root_key: "mcp_servers",
        format: ConfigFormat::Toml,
        cli_bins: &["codex"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::OpenCode,
        root_key: "mcp",
        format: ConfigFormat::Json,
        cli_bins: &["opencode"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::PiAgent,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["pi"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::QwenCode,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["qwen"],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::RooCode,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &[],
        desktop_files: &[],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::VsCode,
        root_key: "servers",
        format: ConfigFormat::Json,
        cli_bins: &["code", "code-insiders", "codium"],
        desktop_files: &["code.desktop", "code-insiders.desktop", "codium.desktop"],
        flatpak_ids: &["com.visualstudio.code", "com.vscodium.codium"],
    },
    AgentDescriptor {
        kind: AgentKind::Windsurf,
        root_key: "mcpServers",
        format: ConfigFormat::Json,
        cli_bins: &["windsurf"],
        desktop_files: &["windsurf.desktop"],
        flatpak_ids: &[],
    },
    AgentDescriptor {
        kind: AgentKind::Zed,
        root_key: "context_servers",
        format: ConfigFormat::Json,
        cli_bins: &["zed", "zeditor"],
        desktop_files: &["dev.zed.Zed.desktop", "zed.desktop"],
        flatpak_ids: &["dev.zed.Zed"],
    },
];

pub(crate) fn descriptor_for(kind: AgentKind) -> &'static AgentDescriptor {
    AGENT_REGISTRY
        .iter()
        .find(|d| d.kind == kind)
        .expect("all AgentKind variants must be in AGENT_REGISTRY")
}

fn env_dir_override(var_name: &str) -> Option<PathBuf> {
    std::env::var_os(var_name)
        .map(|v| v.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn xdg_config_dir(env: &WindowsEnvDirs) -> PathBuf {
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        env.app_data.clone()
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        env.user_profile.join(".config")
    }
}

pub(crate) fn resolve_claude_config_dir(env: &WindowsEnvDirs) -> PathBuf {
    env_dir_override("CLAUDE_CONFIG_DIR").unwrap_or_else(|| env.user_profile.join(".claude"))
}

pub(crate) fn resolve_codex_home(env: &WindowsEnvDirs) -> PathBuf {
    env_dir_override("CODEX_HOME").unwrap_or_else(|| env.user_profile.join(".codex"))
}

pub(crate) fn resolve_opencode_dir(env: &WindowsEnvDirs) -> PathBuf {
    env_dir_override("OPENCODE_CONFIG_DIR")
        .unwrap_or_else(|| xdg_config_dir(env).join("opencode"))
}

pub(crate) fn resolve_pi_agent_dir(env: &WindowsEnvDirs) -> PathBuf {
    env_dir_override("PI_CODING_AGENT_DIR")
        .unwrap_or_else(|| env.user_profile.join(".pi").join("agent"))
}

pub(crate) fn resolve_hermes_home(env: &WindowsEnvDirs) -> PathBuf {
    if let Some(override_dir) = env_dir_override("HERMES_HOME") {
        return override_dir;
    }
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
    let desc = descriptor_for(kind);
    match kind {
        AgentKind::ClaudeCode => {
            let claude_dir = resolve_claude_config_dir(env);
            let config_path = if env_dir_override("CLAUDE_CONFIG_DIR").is_some() {
                claude_dir.join(".claude.json")
            } else {
                env.user_profile.join(".claude.json")
            };
            AgentSpec {
                config_path,
                root_key: desc.root_key,
                format: desc.format,
                router_skill_dir: Some(claude_dir.join("skills").join("waystone-gateway")),
                router_rule_target: Some(RouterRuleTarget::StandaloneFile {
                    path: claude_dir.join("rules").join("waystone-gateway.md"),
                }),
            }
        }
        AgentKind::ClaudeDesktop => AgentSpec {
            config_path: env.app_data.join("Claude").join("claude_desktop_config.json"),
            root_key: desc.root_key,
            format: desc.format,
            router_skill_dir: None,
            router_rule_target: None,
        },
        AgentKind::VsCode => AgentSpec {
            config_path: env.app_data.join("Code").join("User").join("mcp.json"),
            root_key: desc.root_key,
            format: desc.format,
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
            root_key: desc.root_key,
            format: desc.format,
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
            root_key: desc.root_key,
            format: desc.format,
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
            root_key: desc.root_key,
            format: desc.format,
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
            root_key: desc.root_key,
            format: desc.format,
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
        AgentKind::Codex => {
            let codex_home = resolve_codex_home(env);
            AgentSpec {
                config_path: codex_home.join("config.toml"),
                root_key: desc.root_key,
                format: desc.format,
                router_skill_dir: Some(
                    env.user_profile
                        .join(".agents")
                        .join("skills")
                        .join("waystone-gateway"),
                ),
                router_rule_target: Some(RouterRuleTarget::FencedSection {
                    path: codex_home.join("AGENTS.md"),
                }),
            }
        }
        AgentKind::Cline => AgentSpec {
            config_path: env
                .app_data
                .join("Code")
                .join("User")
                .join("globalStorage")
                .join("saoudrizwan.claude-dev")
                .join("settings")
                .join("cline_mcp_settings.json"),
            root_key: desc.root_key,
            format: desc.format,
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
                xdg_config_dir(env).join("zed").join("settings.json")
            },
            root_key: desc.root_key,
            format: desc.format,
            router_skill_dir: None,
            router_rule_target: None,
        },
        AgentKind::OpenCode => {
            let opencode_dir = resolve_opencode_dir(env);
            AgentSpec {
                config_path: opencode_dir.join("opencode.json"),
                root_key: desc.root_key,
                format: desc.format,
                router_skill_dir: Some(opencode_dir.join("skills").join("waystone-gateway")),
                router_rule_target: Some(RouterRuleTarget::FencedSection {
                    path: opencode_dir.join("AGENTS.md"),
                }),
            }
        }
        AgentKind::QwenCode => AgentSpec {
            config_path: env.user_profile.join(".qwen").join("settings.json"),
            root_key: desc.root_key,
            format: desc.format,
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
            root_key: desc.root_key,
            format: desc.format,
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
            root_key: desc.root_key,
            format: desc.format,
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
            root_key: desc.root_key,
            format: desc.format,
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
        AgentKind::Amp => {
            let xdg = xdg_config_dir(env);
            AgentSpec {
                config_path: xdg.join("amp").join("settings.json"),
                root_key: desc.root_key,
                format: desc.format,
                router_skill_dir: Some(xdg.join("agents").join("skills").join("waystone-gateway")),
                router_rule_target: Some(RouterRuleTarget::FencedSection {
                    path: xdg.join("amp").join("AGENTS.md"),
                }),
            }
        }
        AgentKind::LmStudio => AgentSpec {
            config_path: env.user_profile.join(".lmstudio").join("mcp.json"),
            root_key: desc.root_key,
            format: desc.format,
            router_skill_dir: None,
            router_rule_target: None,
        },
        AgentKind::FreebuffCli | AgentKind::FreebuffDesktop => AgentSpec {
            config_path: env.user_profile.join(".agents").join("mcp.json"),
            root_key: desc.root_key,
            format: desc.format,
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
                root_key: desc.root_key,
                format: desc.format,
                router_skill_dir: Some(hermes_home.join("skills").join("waystone-gateway")),
                router_rule_target: Some(RouterRuleTarget::FencedSection {
                    path: hermes_home.join("SOUL.md"),
                }),
            }
        }
        AgentKind::PiAgent => {
            let pi_agent_dir = resolve_pi_agent_dir(env);
            AgentSpec {
                config_path: pi_agent_dir.join("mcp.json"),
                root_key: desc.root_key,
                format: desc.format,
                router_skill_dir: Some(pi_agent_dir.join("skills").join("waystone-gateway")),
                router_rule_target: Some(RouterRuleTarget::FencedSection {
                    path: resolve_pi_rule_path(&pi_agent_dir),
                }),
            }
        }
    }
}

pub(crate) fn agent_spec_with_config(
    kind: AgentKind,
    config: &AppConfig,
    env: &WindowsEnvDirs,
) -> AgentSpec {
    let mut spec = agent_spec(kind, env);
    if let Some(override_path) = config
        .agent_prefs
        .get(kind.as_str())
        .and_then(|p| p.config_path_override.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spec.config_path = PathBuf::from(override_path);
    }
    spec
}
