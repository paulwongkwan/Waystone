use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::models::{AgentTransport, PluginManifest};

pub const DEFAULT_PORT: u16 = 18964;
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PluginUserConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub keep_warm: bool,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub allowed_dirs: Vec<String>,
    #[serde(default)]
    pub oauth_client_id: Option<String>,
    #[serde(default)]
    pub read_only_mode: bool,
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    #[serde(default)]
    pub require_approval_tools: Vec<String>,
    #[serde(default)]
    pub active_oauth_account: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentPreference {
    #[serde(default)]
    pub transport: AgentTransport,
    #[serde(default)]
    pub install_router_skill: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub chrome_path: Option<String>,
    #[serde(default = "default_idle_timeout")]
    pub idle_timeout_secs: u64,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default = "default_true")]
    pub dark_mode: bool,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub launch_on_startup: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub confirm_write_tools: bool,
    #[serde(default)]
    pub watched_skill_dirs: Vec<String>,
    #[serde(default)]
    pub linked_skill_urls: Vec<String>,
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginUserConfig>,
    #[serde(default)]
    pub custom_plugins: Vec<PluginManifest>,
    #[serde(default)]
    pub agent_prefs: BTreeMap<String, AgentPreference>,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_idle_timeout() -> u64 {
    DEFAULT_IDLE_TIMEOUT_SECS
}

fn default_true() -> bool {
    true
}

fn default_language() -> String {
    "en".to_string()
}

pub fn is_zh_hk(lang: &str) -> bool {
    let l = lang.trim().to_ascii_lowercase();
    l == "zh-hk" || l == "zh_hk" || l == "zh-hant-hk"
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut plugins = BTreeMap::new();
        for id in ["filesystem", "fetch", "time"] {
            let mut cfg = PluginUserConfig {
                enabled: true,
                ..Default::default()
            };
            if id == "filesystem" {
                cfg.allowed_dirs = default_allowed_dirs();
            }
            plugins.insert(id.to_string(), cfg);
        }

        Self {
            port: DEFAULT_PORT,
            chrome_path: None,
            idle_timeout_secs: DEFAULT_IDLE_TIMEOUT_SECS,
            minimize_to_tray: true,
            dark_mode: true,
            language: default_language(),
            launch_on_startup: false,
            auto_check_updates: true,
            confirm_write_tools: false,
            watched_skill_dirs: default_skill_dirs(),
            linked_skill_urls: Vec::new(),
            plugins,
            custom_plugins: Vec::new(),
            agent_prefs: BTreeMap::new(),
        }
    }
}

/// Returns the user's home directory (`USERPROFILE` on Windows, `HOME` on macOS/Unix).
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
    }
}

/// Returns the default Waystone application data directory
/// (`%APPDATA%\Waystone` on Windows, `~/Library/Application Support/Waystone` on macOS).
pub fn default_appdata_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|u| u.join("AppData").join("Roaming")))
        .unwrap_or_else(|| PathBuf::from("."));
    #[cfg(target_os = "macos")]
    let base = home_dir()
        .map(|h| h.join("Library").join("Application Support"))
        .unwrap_or_else(|| PathBuf::from("."));
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Waystone")
}

/// Reads an optional custom data directory override stored in `%APPDATA%\Waystone\data_dir.txt`.
pub fn custom_data_dir_override() -> Option<String> {
    let pointer_file = default_appdata_dir().join("data_dir.txt");
    let raw = std::fs::read_to_string(pointer_file).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Persists (or clears when `None`/empty) the custom data directory override pointer.
pub fn set_custom_data_dir(dir: Option<&str>) -> Result<()> {
    let default_dir = default_appdata_dir();
    let pointer_file = default_dir.join("data_dir.txt");
    match dir.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => {
            let custom_path = PathBuf::from(custom);
            std::fs::create_dir_all(&custom_path)?;
            std::fs::create_dir_all(&default_dir)?;
            std::fs::write(&pointer_file, custom)?;
        }
        None => {
            if pointer_file.exists() {
                let _ = std::fs::remove_file(&pointer_file);
            }
        }
    }
    Ok(())
}

/// Returns the active Waystone data directory (`WAYSTONE_DATA_DIR`, custom override, or `%APPDATA%\Waystone`), creating it if missing.
pub fn waystone_data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("WAYSTONE_DATA_DIR") {
        let p = PathBuf::from(override_dir);
        let _ = std::fs::create_dir_all(&p);
        return p;
    }
    let dir = custom_data_dir_override()
        .map(PathBuf::from)
        .unwrap_or_else(default_appdata_dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn default_skill_dirs() -> Vec<String> {
    let mut dirs = vec![waystone_data_dir().join("skills").to_string_lossy().into_owned()];
    if let Some(home) = home_dir() {
        dirs.push(home.join(".agents").join("skills").to_string_lossy().into_owned());
        dirs.push(home.join(".claude").join("skills").to_string_lossy().into_owned());
        dirs.push(
            home.join(".gemini")
                .join("config")
                .join("skills")
                .to_string_lossy()
                .into_owned(),
        );
    }
    dirs
}

pub fn default_allowed_dirs() -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(home) = home_dir() {
        let docs = home.join("Documents");
        if docs.exists() {
            dirs.push(docs.to_string_lossy().into_owned());
        } else {
            dirs.push(home.to_string_lossy().into_owned());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let s = cwd.to_string_lossy().into_owned();
        if !dirs.iter().any(|d| d.eq_ignore_ascii_case(&s)) {
            dirs.push(s);
        }
    }
    dirs
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        waystone_data_dir().join("config.toml")
    }

    pub fn load_or_default() -> Self {
        let path = Self::config_path();
        Self::load_from_path(&path).unwrap_or_else(|_| {
            let cfg = Self::default();
            let _ = cfg.save_to_path(&path);
            cfg
        })
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read config at {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&text)
            .with_context(|| format!("Failed to parse config TOML at {}", path.display()))?;
        if cfg.watched_skill_dirs.is_empty() {
            cfg.watched_skill_dirs = default_skill_dirs();
        }
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to_path(&Self::config_path())
    }

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, content)?;
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn is_plugin_enabled(&self, id: &str, default_enabled: bool) -> bool {
        self.plugins
            .get(id)
            .map(|c| c.enabled)
            .unwrap_or(default_enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_transport_prefs_in_config_toml_load_with_http_default() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            r#"
port = 47200

[agent_prefs.claude-code]
transport = "stdio"
install_router_skill = true

[agent_prefs.antigravity]
install_router_skill = false
"#,
        )
        .unwrap();

        let cfg = AppConfig::load_from_path(&cfg_path).unwrap();
        assert_eq!(cfg.port, 47200);
        assert_eq!(cfg.language, "en");
        assert_eq!(cfg.agent_prefs["claude-code"].transport, AgentTransport::Stdio);
        assert!(cfg.agent_prefs["claude-code"].install_router_skill);
        assert_eq!(cfg.agent_prefs["antigravity"].transport, AgentTransport::Http);
    }

    #[test]
    fn language_defaults_to_en_persists_zh_hk_and_is_zh_hk_matches_variants() {
        assert!(is_zh_hk("zh-HK"));
        assert!(is_zh_hk("zh_hk"));
        assert!(is_zh_hk("ZH-HANT-HK"));
        assert!(!is_zh_hk("en"));

        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.language, "en");
        cfg.language = "zh-HK".to_string();
        cfg.save_to_path(&cfg_path).unwrap();

        let loaded = AppConfig::load_from_path(&cfg_path).unwrap();
        assert_eq!(loaded.language, "zh-HK");
        assert!(is_zh_hk(&loaded.language));
    }

    #[test]
    fn tool_safety_and_updater_config_round_trip_and_default_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        let mut cfg = AppConfig::default();
        assert!(cfg.auto_check_updates);
        assert!(!cfg.confirm_write_tools);

        cfg.auto_check_updates = false;
        cfg.confirm_write_tools = true;

        let p = cfg.plugins.entry("google-gmail".into()).or_default();
        p.read_only_mode = true;
        p.disabled_tools = vec!["send_message".into()];
        p.require_approval_tools = vec!["modify_labels".into()];
        p.active_oauth_account = Some("work".into());

        cfg.save_to_path(&cfg_path).unwrap();
        let loaded = AppConfig::load_from_path(&cfg_path).unwrap();
        assert!(!loaded.auto_check_updates);
        assert!(loaded.confirm_write_tools);
        assert!(loaded.plugins["google-gmail"].read_only_mode);
        assert_eq!(loaded.plugins["google-gmail"].disabled_tools, vec!["send_message"]);
        assert_eq!(
            loaded.plugins["google-gmail"].require_approval_tools,
            vec!["modify_labels"]
        );
        assert_eq!(
            loaded.plugins["google-gmail"].active_oauth_account.as_deref(),
            Some("work")
        );
    }
}
