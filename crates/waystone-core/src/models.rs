use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Runtime mechanism used by an MCP plugin.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginRuntime {
    Builtin,
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env_keys: Vec<String>,
    },
    RemoteHttp {
        url: String,
        #[serde(default)]
        auth_mode: AuthMode,
    },
}

/// Authentication mechanism for a remote HTTP MCP plugin.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    None,
    OAuth2 {
        #[serde(default)]
        scopes: Vec<String>,
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        authorization_endpoint: Option<String>,
        #[serde(default)]
        token_endpoint: Option<String>,
    },
    BearerSecret {
        secret_key: String,
        #[serde(default)]
        hint: String,
    },
    HeaderSecret {
        header_name: String,
        secret_key: String,
        #[serde(default)]
        hint: String,
    },
}

/// Static + catalog definition of an MCP plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub runtime: PluginRuntime,
    #[serde(default)]
    pub default_enabled: bool,
    #[serde(default)]
    pub custom: bool,
    #[serde(default)]
    pub bundled_skill_names: Vec<String>,
    #[serde(default)]
    pub setup_instructions: Option<String>,
    #[serde(default)]
    pub setup_url: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub secret_required: bool,
}

/// MCP tool annotations (2025-03-26+ spec hints).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ToolAnnotations {
    #[serde(default, rename = "readOnlyHint")]
    pub read_only_hint: Option<bool>,
    #[serde(default, rename = "destructiveHint")]
    pub destructive_hint: Option<bool>,
    #[serde(default, rename = "idempotentHint")]
    pub idempotent_hint: Option<bool>,
    #[serde(default, rename = "openWorldHint")]
    pub open_world_hint: Option<bool>,
}

/// Cached MCP tool definition stored in SQLite for fast <5ms `search_tools`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolRecord {
    pub plugin_id: String,
    pub tool_name: String,
    pub qualified_name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    #[serde(default)]
    pub annotations: Option<ToolAnnotations>,
    pub updated_at: String,
}

/// Parsed YAML frontmatter from a `SKILL.md` file.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SkillFrontmatter {
    pub name: String,
    pub description: String,
    pub owner: Option<String>,
    #[serde(alias = "qualifiedName")]
    pub qualified_name: Option<String>,
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub license: Option<String>,
    pub version: Option<String>,
    pub plugin: Option<String>,
    #[serde(default, alias = "requiresPlugins")]
    pub requires_plugins: Vec<String>,
    #[serde(default, alias = "requiresTools")]
    pub requires_tools: Vec<String>,
    #[serde(default, alias = "homepageUrl", alias = "homepage")]
    pub homepage_url: Option<String>,
    #[serde(default, alias = "sourceUrl", alias = "url")]
    pub source_url: Option<String>,
}

/// Manifest entry for a file bundled alongside `SKILL.md` (no contents loaded into RAM).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillFileEntry {
    pub rel_path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Freshness metadata returned by Skill Gateway endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogFreshness {
    pub indexed_at: String,
    pub catalog_revision: u64,
    pub stale: bool,
    pub sources_count: usize,
}

/// Summary skill record used in list/search responses (omits file blobs and content).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSummary {
    pub qualified_name: String,
    pub name: String,
    pub owner: String,
    pub description: String,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub version: Option<String>,
    pub license: Option<String>,
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub requires_plugins: Vec<String>,
    #[serde(default)]
    pub requires_tools: Vec<String>,
    pub source: String,
    pub source_url: Option<String>,
    #[serde(default)]
    pub homepage_url: Option<String>,
    #[serde(default)]
    pub pinned_commit: Option<String>,
    pub available: bool,
    pub usage_count: u64,
    pub last_used_at: Option<String>,
    pub updated_at: String,
}

/// Batch metadata response item (explicitly omits files, content, and analytics/usage fields).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchSkillMetadata {
    pub qualified_name: String,
    pub name: String,
    pub owner: String,
    pub description: String,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub version: Option<String>,
    pub license: Option<String>,
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub requires_plugins: Vec<String>,
    #[serde(default)]
    pub requires_tools: Vec<String>,
    pub source: String,
    pub source_url: Option<String>,
    #[serde(default)]
    pub homepage_url: Option<String>,
    #[serde(default)]
    pub pinned_commit: Option<String>,
    pub available: bool,
}

/// Full skill detail returned by `GET /api/skills/{*qualifiedName}` and MCP `get_skill`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDetail {
    pub qualified_name: String,
    pub name: String,
    pub owner: String,
    pub description: String,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub version: Option<String>,
    pub license: Option<String>,
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub requires_plugins: Vec<String>,
    #[serde(default)]
    pub requires_tools: Vec<String>,
    pub source: String,
    pub source_url: Option<String>,
    #[serde(default)]
    pub homepage_url: Option<String>,
    #[serde(default)]
    pub pinned_commit: Option<String>,
    pub skill_path: Option<String>,
    pub available: bool,
    pub usage_count: u64,
    pub last_used_at: Option<String>,
    pub last_synced_at: Option<String>,
    pub updated_at: String,
    pub files: Vec<SkillFileEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    pub freshness: CatalogFreshness,
}

/// Internal record used when indexing a skill into SQLite.
#[derive(Debug, Clone, Default)]
pub struct SkillIndexEntry {
    pub qualified_name: String,
    pub name: String,
    pub owner: String,
    pub description: String,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub version: Option<String>,
    pub license: Option<String>,
    pub plugin_id: Option<String>,
    pub requires_plugins: Vec<String>,
    pub requires_tools: Vec<String>,
    pub source: String,
    pub source_url: Option<String>,
    pub homepage_url: Option<String>,
    pub pinned_commit: Option<String>,
    pub etag: Option<String>,
    pub skill_path: Option<String>,
    pub inline_content: Option<String>,
    pub available: bool,
    pub files: Vec<SkillFileEntry>,
}

/// Audit log row for gateway operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: i64,
    pub ts: String,
    pub kind: String,
    pub target: String,
    pub plugin_id: Option<String>,
    pub duration_ms: i64,
    pub ok: bool,
    pub message: String,
}

/// Supported Windows AI agent identifiers.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    ClaudeCode,
    ClaudeDesktop,
    VsCode,
    Cursor,
    Windsurf,
    GeminiCli,
    Antigravity,
    Codex,
    Cline,
    Zed,
    OpenCode,
    QwenCode,
    CopilotCli,
    RooCode,
    Kiro,
    Amp,
    LmStudio,
    FreebuffCli,
    FreebuffDesktop,
    Hermes,
    PiAgent,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::ClaudeDesktop => "claude-desktop",
            Self::VsCode => "vs-code",
            Self::Cursor => "cursor",
            Self::Windsurf => "windsurf",
            Self::GeminiCli => "gemini-cli",
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
            Self::Cline => "cline",
            Self::Zed => "zed",
            Self::OpenCode => "opencode",
            Self::QwenCode => "qwen-code",
            Self::CopilotCli => "copilot-cli",
            Self::RooCode => "roo-code",
            Self::Kiro => "kiro",
            Self::Amp => "amp",
            Self::LmStudio => "lm-studio",
            Self::FreebuffCli => "freebuff-cli",
            Self::FreebuffDesktop => "freebuff-desktop",
            Self::Hermes => "hermes",
            Self::PiAgent => "pi-agent",
        }
    }

    /// Parses an agent identifier string matching all [`AgentKind::as_str`] hyphenated IDs
    /// plus legacy underscored / compact aliases.
    pub fn from_str_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude-code" | "claude_code" => Some(Self::ClaudeCode),
            "claude-desktop" | "claude_desktop" => Some(Self::ClaudeDesktop),
            "vs-code" | "vs_code" | "vscode" => Some(Self::VsCode),
            "cursor" => Some(Self::Cursor),
            "windsurf" => Some(Self::Windsurf),
            "gemini-cli" | "gemini_cli" => Some(Self::GeminiCli),
            "antigravity" => Some(Self::Antigravity),
            "codex" => Some(Self::Codex),
            "cline" => Some(Self::Cline),
            "zed" => Some(Self::Zed),
            "opencode" | "open-code" | "open_code" => Some(Self::OpenCode),
            "qwen-code" | "qwen_code" => Some(Self::QwenCode),
            "copilot-cli" | "copilot_cli" => Some(Self::CopilotCli),
            "roo-code" | "roo_code" => Some(Self::RooCode),
            "kiro" => Some(Self::Kiro),
            "amp" => Some(Self::Amp),
            "lm-studio" | "lm_studio" | "lmstudio" => Some(Self::LmStudio),
            "freebuff-cli" | "freebuff_cli" => Some(Self::FreebuffCli),
            "freebuff-desktop" | "freebuff_desktop" => Some(Self::FreebuffDesktop),
            "hermes" => Some(Self::Hermes),
            "pi-agent" | "pi_agent" => Some(Self::PiAgent),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code (CLI)",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::VsCode => "VS Code (Copilot MCP)",
            Self::Cursor => "Cursor",
            Self::Windsurf => "Windsurf",
            Self::GeminiCli => "Gemini CLI",
            Self::Antigravity => "Antigravity",
            Self::Codex => "OpenAI Codex CLI",
            Self::Cline => "Cline (VS Code)",
            Self::Zed => "Zed",
            Self::OpenCode => "OpenCode",
            Self::QwenCode => "Qwen Code (CLI)",
            Self::CopilotCli => "GitHub Copilot CLI",
            Self::RooCode => "Roo Code (VS Code)",
            Self::Kiro => "Kiro (AWS)",
            Self::Amp => "Amp (Sourcegraph)",
            Self::LmStudio => "LM Studio",
            Self::FreebuffCli => "Freebuff CLI",
            Self::FreebuffDesktop => "Freebuff Desktop",
            Self::Hermes => "Hermes",
            Self::PiAgent => "Pi Agent",
        }
    }
}

/// Transport mode used when injecting Waystone into an AI agent config.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentTransport {
    #[default]
    Http,
    Stdio,
}

/// Global strategy for dynamically injected Waystone agent guidance (Skill / Brief Rule).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentGuidanceMode {
    None,
    #[default]
    SkillOnly,
    SkillAndRule,
}

impl AgentGuidanceMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SkillOnly => "skill_only",
            Self::SkillAndRule => "skill_and_rule",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Self::None,
            "skill_and_rule" | "both" | "rule" => Self::SkillAndRule,
            _ => Self::SkillOnly,
        }
    }

    pub fn wants_skill(self) -> bool {
        matches!(self, Self::SkillOnly | Self::SkillAndRule)
    }

    pub fn wants_rule(self) -> bool {
        matches!(self, Self::SkillAndRule)
    }
}

/// Detected status of an AI agent on the local Windows PC.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStatus {
    pub kind: AgentKind,
    pub display_name: String,
    pub installed: bool,
    pub connected: bool,
    pub config_path: String,
    pub config_exists: bool,
    pub transport: AgentTransport,
    pub endpoint_url: String,
    pub stdio_command: String,
    pub router_skill_installed: bool,
    pub router_skill_supported: bool,
    pub router_rule_installed: bool,
    pub router_rule_supported: bool,
    pub guidance_mode: AgentGuidanceMode,
    pub detection_reason: String,
    pub extra: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_kind_from_str_id_matches_all_canonical_and_underscored_aliases() {
        let all = [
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
            AgentKind::OpenCode,
            AgentKind::QwenCode,
            AgentKind::CopilotCli,
            AgentKind::RooCode,
            AgentKind::Kiro,
            AgentKind::Amp,
            AgentKind::LmStudio,
            AgentKind::FreebuffCli,
            AgentKind::FreebuffDesktop,
            AgentKind::Hermes,
            AgentKind::PiAgent,
        ];
        for kind in all {
            assert_eq!(AgentKind::from_str_id(kind.as_str()), Some(kind));
            let underscored = kind.as_str().replace('-', "_");
            assert_eq!(AgentKind::from_str_id(&underscored), Some(kind));
            assert_eq!(
                AgentKind::from_str_id(&format!("  {}  ", kind.as_str().to_uppercase())),
                Some(kind)
            );
        }
        assert_eq!(AgentKind::from_str_id("vscode"), Some(AgentKind::VsCode));
        assert_eq!(AgentKind::from_str_id("open-code"), Some(AgentKind::OpenCode));
        assert_eq!(AgentKind::from_str_id("lmstudio"), Some(AgentKind::LmStudio));
        assert_eq!(AgentKind::from_str_id("unknown-agent"), None);
    }
}
