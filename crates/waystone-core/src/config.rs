use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::models::{AgentGuidanceMode, AgentKind, AgentTransport, PluginManifest};

pub const DEFAULT_PORT: u16 = 18964;
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 300;
static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Generates a unique temporary file path in the same directory as `target`.
pub fn unique_tmp_path(target: &Path, label: &str) -> PathBuf {
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    target.with_file_name(format!(".{name}.{label}.{pid}.{seq}.tmp"))
}

fn is_retryable_windows_rename_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

/// Atomically renames `src` to `dst`, retrying transient Windows sharing/AV locks.
pub fn rename_with_retry(src: &Path, dst: &Path) -> std::io::Result<()> {
    let delays = [15u64, 30, 60, 120];
    let mut attempt = 0usize;
    loop {
        match std::fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && is_retryable_windows_rename_error(&err)
                    && attempt < delays.len() =>
            {
                std::thread::sleep(std::time::Duration::from_millis(delays[attempt]));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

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
    #[serde(default)]
    pub auto_allow_elicitation: bool,
    #[serde(default)]
    pub auto_allow_elicitation_always: bool,
    #[serde(default)]
    pub max_concurrency: Option<usize>,
    #[serde(default)]
    pub rate_limit_per_min: Option<u32>,
    #[serde(default)]
    pub enable_read_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentPreference {
    #[serde(default)]
    pub transport: AgentTransport,
    #[serde(default)]
    pub install_router_skill: bool,
    #[serde(default)]
    pub guidance_mode: Option<AgentGuidanceMode>,
    /// Whether the user connected this client through Waystone (None = unknown/legacy).
    #[serde(default)]
    pub connected: Option<bool>,
    #[serde(default)]
    pub config_path_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct WorkspaceProfile {
    #[serde(default)]
    pub enabled_plugins: BTreeMap<String, bool>,
    #[serde(default)]
    pub skill_overrides: BTreeMap<String, bool>,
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
    pub agent_guidance_mode: AgentGuidanceMode,
    #[serde(default = "default_skill_dirs")]
    pub watched_skill_dirs: Vec<String>,
    #[serde(default)]
    pub linked_skill_urls: Vec<String>,
    #[serde(default)]
    pub skill_overrides: BTreeMap<String, bool>,
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginUserConfig>,
    #[serde(default)]
    pub custom_plugins: Vec<PluginManifest>,
    #[serde(default)]
    pub agent_prefs: BTreeMap<String, AgentPreference>,
    #[serde(default)]
    pub onboarding_dismissed: bool,
    /// One-time migration marker: skills are off unless the user enabled them.
    #[serde(default)]
    pub skills_default_off_applied: bool,
    #[serde(default)]
    pub require_local_auth: bool,
    #[serde(default = "default_true")]
    pub allow_agent_custom_plugins: bool,
    #[serde(default)]
    pub require_mutating_tool_approval: bool,
    #[serde(default)]
    pub allow_private_remote_mcp: bool,
    #[serde(default = "default_update_channel")]
    pub update_channel: String,
    #[serde(default = "default_log_retention_days")]
    pub log_retention_days: u32,
    #[serde(default = "default_audit_log_retention")]
    pub audit_log_retention: usize,
    /// When enabled by the user in Settings, records all runtime/tool/GUI errors to `logs/error.log`.
    #[serde(default)]
    pub error_log_enabled: bool,
    #[serde(default)]
    pub profiles: BTreeMap<String, WorkspaceProfile>,
    #[serde(default)]
    pub active_profile: Option<String>,
    /// Runtime-only port override (--port); never persisted.
    #[serde(skip)]
    pub runtime_port_override: Option<u16>,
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

fn default_update_channel() -> String {
    "beta".to_string()
}

fn default_log_retention_days() -> u32 {
    7
}

fn default_audit_log_retention() -> usize {
    2000
}

pub fn is_zh_hk(lang: &str) -> bool {
    let l = lang.trim().to_ascii_lowercase();
    l == "zh-hk" || l == "zh_hk" || l == "zh-hant-hk"
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            chrome_path: None,
            idle_timeout_secs: DEFAULT_IDLE_TIMEOUT_SECS,
            minimize_to_tray: true,
            dark_mode: true,
            language: default_language(),
            launch_on_startup: false,
            auto_check_updates: true,
            agent_guidance_mode: AgentGuidanceMode::SkillOnly,
            watched_skill_dirs: default_skill_dirs(),
            linked_skill_urls: Vec::new(),
            skill_overrides: BTreeMap::new(),
            plugins: BTreeMap::new(),
            custom_plugins: Vec::new(),
            agent_prefs: BTreeMap::new(),
            onboarding_dismissed: false,
            skills_default_off_applied: false,
            require_local_auth: false,
            allow_agent_custom_plugins: true,
            require_mutating_tool_approval: false,
            allow_private_remote_mcp: false,
            update_channel: default_update_channel(),
            log_retention_days: default_log_retention_days(),
            audit_log_retention: default_audit_log_retention(),
            error_log_enabled: false,
            profiles: BTreeMap::new(),
            active_profile: None,
            runtime_port_override: None,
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
/// (`%APPDATA%\Waystone` on Windows, `~/Library/Application Support/Waystone` on macOS,
/// `~/.config/Waystone` on Linux).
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

static LAST_LOAD_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn set_last_load_error(msg: String) {
    if let Ok(mut g) = LAST_LOAD_ERROR.lock() {
        *g = Some(msg);
    }
}

/// Takes (and clears) the message describing a config load failure, if any.
pub fn take_last_load_error() -> Option<String> {
    LAST_LOAD_ERROR.lock().ok().and_then(|mut g| g.take())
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

impl AppConfig {
    pub fn config_path() -> PathBuf {
        waystone_data_dir().join("config.toml")
    }

    pub fn load_or_default() -> Self {
        Self::load_or_default_at(&Self::config_path())
    }

    /// Loads the config at `path`. A missing file restores from `config.toml.bak` when present;
    /// an unreadable file is preserved as `.corrupt-<ts>` and recovered from the backup if possible.
    /// Existing user data is never overwritten with defaults.
    pub fn load_or_default_at(path: &Path) -> Self {
        let bak = path.with_extension("toml.bak");
        if !path.exists() {
            if let Ok(cfg) = Self::load_from_path(&bak) {
                let _ = cfg.save_to_path(path);
                return cfg;
            }
            let cfg = Self::default();
            let _ = cfg.save_to_path(path);
            return cfg;
        }
        match Self::load_from_path(path) {
            Ok(cfg) => cfg,
            Err(err) => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
                let backup = path.with_extension(format!("toml.corrupt-{stamp}-{seq}"));
                let _ = std::fs::copy(path, &backup);
                tracing::error!("config.toml unreadable ({err:#}); copy at {}", backup.display());
                if let Ok(cfg) = Self::load_from_path(&bak) {
                    set_last_load_error(format!(
                        "Settings file could not be read ({err}). Restored your last good settings from the automatic backup; the damaged file was kept at {}.",
                        backup.display()
                    ));
                    // Do not overwrite the unreadable file until the user changes something.
                    return cfg;
                }
                set_last_load_error(format!(
                    "Settings file could not be read ({err}). A copy was saved to {}. Using defaults for this session.",
                    backup.display()
                ));
                Self::default()
            }
        }
    }
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read config at {}", path.display()))?;
        let mut cfg: Self = toml::from_str(&text)
            .with_context(|| format!("Failed to parse config TOML at {}", path.display()))?;
        if cfg.port == 0 {
            tracing::warn!(
                "config at {} specified port = 0; falling back to default port {}",
                path.display(),
                DEFAULT_PORT
            );
            cfg.port = DEFAULT_PORT;
        }
        Ok(cfg)
    }

    /// Port the gateway actually listens on (honours the runtime-only `--port` override).
    pub fn effective_port(&self) -> u16 {
        let port = self.runtime_port_override.unwrap_or(self.port);
        if port == 0 {
            DEFAULT_PORT
        } else {
            port
        }
    }
    pub fn save(&self) -> Result<()> {
        self.save_to_path(&Self::config_path())
    }

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)?;
        let tmp = unique_tmp_path(path, "config");
        if path.is_file() {
            // Only refresh `.bak` when the existing primary file parses cleanly as a valid
            // `AppConfig`, so a corrupt primary never overwrites a good backup.
            if let Ok(existing_text) = std::fs::read_to_string(path) {
                if toml::from_str::<Self>(&existing_text).is_ok() {
                    let bak = path.with_extension("toml.bak");
                    let bak_tmp = unique_tmp_path(&bak, "config-bak");
                    let bak_write = (|| -> Result<()> {
                        use std::io::Write;
                        let mut f = std::fs::File::create(&bak_tmp)?;
                        f.write_all(existing_text.as_bytes())?;
                        f.sync_all()?;
                        Ok(())
                    })();
                    if bak_write.is_ok() {
                        if rename_with_retry(&bak_tmp, &bak).is_err() {
                            let _ = std::fs::remove_file(&bak_tmp);
                        }
                    } else {
                        let _ = std::fs::remove_file(&bak_tmp);
                    }
                }
            }
        }
        let write_res = (|| -> Result<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(content.as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = rename_with_retry(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    pub fn is_plugin_enabled(&self, id: &str, default_enabled: bool) -> bool {
        self.plugins
            .get(id)
            .map(|c| c.enabled)
            .unwrap_or(default_enabled)
    }

    pub fn effective_guidance_mode(&self, kind: AgentKind) -> AgentGuidanceMode {
        if let Some(pref) = self.agent_prefs.get(kind.as_str()) {
            if let Some(mode) = pref.guidance_mode {
                return mode;
            }
            if pref.install_router_skill {
                return AgentGuidanceMode::SkillOnly;
            }
        }
        self.agent_guidance_mode
    }

    pub fn skill_override(&self, qualified_name: &str) -> Option<bool> {
        self.skill_overrides.get(qualified_name).copied()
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

        cfg.auto_check_updates = false;

        let p = cfg.plugins.entry("google-gmail".into()).or_default();
        p.read_only_mode = true;
        p.disabled_tools = vec!["send_message".into()];
        p.active_oauth_account = Some("work".into());

        cfg.save_to_path(&cfg_path).unwrap();
        let loaded = AppConfig::load_from_path(&cfg_path).unwrap();
        assert!(!loaded.auto_check_updates);
        assert!(loaded.plugins["google-gmail"].read_only_mode);
        assert_eq!(loaded.plugins["google-gmail"].disabled_tools, vec!["send_message"]);
        assert_eq!(
            loaded.plugins["google-gmail"].active_oauth_account.as_deref(),
            Some("work")
        );
    }

    #[test]
    fn agent_guidance_mode_defaults_to_skill_only_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        // Legacy TOML omitting `agent_guidance_mode`
        std::fs::write(&cfg_path, "port = 47200\n").unwrap();
        let legacy = AppConfig::load_from_path(&cfg_path).unwrap();
        assert_eq!(legacy.agent_guidance_mode, AgentGuidanceMode::SkillOnly);

        for mode in [
            AgentGuidanceMode::None,
            AgentGuidanceMode::SkillOnly,
            AgentGuidanceMode::SkillAndRule,
        ] {
            let cfg = AppConfig {
                agent_guidance_mode: mode,
                ..Default::default()
            };
            cfg.save_to_path(&cfg_path).unwrap();
            let loaded = AppConfig::load_from_path(&cfg_path).unwrap();
            assert_eq!(loaded.agent_guidance_mode, mode);
        }

        // Per-client override takes precedence over global default and legacy flag
        let mut per_client = AppConfig::default();
        assert_eq!(
            per_client.effective_guidance_mode(AgentKind::Antigravity),
            AgentGuidanceMode::SkillOnly
        );
        per_client.agent_prefs.insert(
            "antigravity".into(),
            AgentPreference {
                transport: AgentTransport::Http,
                install_router_skill: true,
                guidance_mode: Some(AgentGuidanceMode::SkillAndRule),
                connected: None,
                config_path_override: None,
            },
        );
        per_client.agent_prefs.insert(
            "codex".into(),
            AgentPreference {
                transport: AgentTransport::Http,
                install_router_skill: false,
                guidance_mode: Some(AgentGuidanceMode::None),
                connected: None,
                config_path_override: None,
            },
        );
        assert_eq!(
            per_client.effective_guidance_mode(AgentKind::Antigravity),
            AgentGuidanceMode::SkillAndRule
        );
        assert_eq!(
            per_client.effective_guidance_mode(AgentKind::Codex),
            AgentGuidanceMode::None
        );
        per_client.save_to_path(&cfg_path).unwrap();
        let reloaded = AppConfig::load_from_path(&cfg_path).unwrap();
        assert_eq!(
            reloaded.effective_guidance_mode(AgentKind::Antigravity),
            AgentGuidanceMode::SkillAndRule
        );
        assert_eq!(
            reloaded.effective_guidance_mode(AgentKind::Codex),
            AgentGuidanceMode::None
        );
    }

    #[test]
    fn skill_overrides_default_empty_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        // Legacy TOML without `skill_overrides`
        std::fs::write(&cfg_path, "port = 47200\n").unwrap();
        let legacy = AppConfig::load_from_path(&cfg_path).unwrap();
        assert!(legacy.skill_overrides.is_empty());
        assert_eq!(legacy.skill_override("stripe/stripe-best-practices"), None);

        let mut cfg = AppConfig::default();
        cfg.skill_overrides
            .insert("stripe/stripe-best-practices".into(), false);
        cfg.skill_overrides
            .insert("github/gh-cli".into(), true);
        cfg.save_to_path(&cfg_path).unwrap();

        let loaded = AppConfig::load_from_path(&cfg_path).unwrap();
        assert_eq!(
            loaded.skill_override("stripe/stripe-best-practices"),
            Some(false)
        );
        assert_eq!(loaded.skill_override("github/gh-cli"), Some(true));
        assert_eq!(loaded.skill_override("other/missing"), None);
    }

    #[test]
    fn corrupt_config_is_backed_up_not_overwritten_and_empty_watch_dirs_persist() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(&cfg_path, "port = [not valid").unwrap();
        assert!(AppConfig::load_from_path(&cfg_path).is_err());

        let mut cfg = AppConfig::default();
        cfg.watched_skill_dirs.clear();
        cfg.save_to_path(&cfg_path).unwrap();
        let loaded = AppConfig::load_from_path(&cfg_path).unwrap();
        assert!(loaded.watched_skill_dirs.is_empty());
        assert!(!loaded.onboarding_dismissed);

        let cfg2 = AppConfig {
            runtime_port_override: Some(1234),
            ..Default::default()
        };
        assert_eq!(cfg2.effective_port(), 1234);
        cfg2.save_to_path(&cfg_path).unwrap();
        assert_eq!(AppConfig::load_from_path(&cfg_path).unwrap().port, DEFAULT_PORT);
    }

    #[test]
    fn missing_or_corrupt_config_is_restored_from_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut cfg = AppConfig::default();
        cfg.plugins.entry("github".into()).or_default().enabled = true;
        cfg.save_to_path(&path).unwrap();
        // Second save creates the .bak of the first good file.
        cfg.save_to_path(&path).unwrap();
        assert!(path.with_extension("toml.bak").is_file());

        // Corrupt file -> restored from backup, damaged file untouched.
        std::fs::write(&path, "not [valid").unwrap();
        let loaded = AppConfig::load_or_default_at(&path);
        assert!(loaded.plugins["github"].enabled);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not [valid");

        // Missing file -> restored from backup and written back.
        std::fs::remove_file(&path).unwrap();
        let loaded = AppConfig::load_or_default_at(&path);
        assert!(loaded.plugins["github"].enabled);
        assert!(path.is_file());
    }

    #[test]
    fn save_to_path_does_not_overwrite_good_bak_with_corrupt_primary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let bak = path.with_extension("toml.bak");

        let mut good = AppConfig::default();
        good.plugins.entry("github".into()).or_default().enabled = true;
        good.save_to_path(&path).unwrap();
        // Second save refreshes `.bak` with the good primary.
        good.save_to_path(&path).unwrap();
        let good_bak_before = std::fs::read_to_string(&bak).unwrap();
        assert!(AppConfig::load_from_path(&bak).unwrap().plugins["github"].enabled);

        // Corrupt the primary file on disk.
        std::fs::write(&path, "port = [corrupt").unwrap();

        // Saving a new config must NOT clobber `.bak` with the corrupt primary bytes.
        let mut updated = AppConfig::default();
        updated.plugins.entry("linear".into()).or_default().enabled = true;
        updated.save_to_path(&path).unwrap();

        assert_eq!(std::fs::read_to_string(&bak).unwrap(), good_bak_before);
        assert!(AppConfig::load_from_path(&path).unwrap().plugins["linear"].enabled);
    }

    #[test]
    fn load_from_path_normalizes_zero_port_to_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "port = 0\n").unwrap();

        let loaded = AppConfig::load_from_path(&path).unwrap();
        assert_eq!(loaded.port, DEFAULT_PORT);
        assert_eq!(loaded.effective_port(), DEFAULT_PORT);

        let zero_in_mem = AppConfig {
            port: 0,
            ..Default::default()
        };
        assert_eq!(zero_in_mem.effective_port(), DEFAULT_PORT);
    }

    #[test]
    fn windows_retryable_rename_errors_include_sharing_and_lock_violations() {
        assert!(is_retryable_windows_rename_error(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied"
        )));
        assert!(is_retryable_windows_rename_error(
            &std::io::Error::from_raw_os_error(5)
        ));
        assert!(is_retryable_windows_rename_error(
            &std::io::Error::from_raw_os_error(32)
        ));
        assert!(is_retryable_windows_rename_error(
            &std::io::Error::from_raw_os_error(33)
        ));
        assert!(!is_retryable_windows_rename_error(&std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "missing"
        )));
    }

    #[test]
    fn error_log_enabled_defaults_false_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");

        let default_cfg = AppConfig::default();
        assert!(!default_cfg.error_log_enabled);
        default_cfg.save_to_path(&path).unwrap();
        assert!(!AppConfig::load_from_path(&path).unwrap().error_log_enabled);

        let enabled_cfg = AppConfig {
            error_log_enabled: true,
            ..Default::default()
        };
        enabled_cfg.save_to_path(&path).unwrap();
        assert!(AppConfig::load_from_path(&path).unwrap().error_log_enabled);
    }
}