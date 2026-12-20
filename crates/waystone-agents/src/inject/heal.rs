use std::path::Path;
use toml_edit::DocumentMut;
use waystone_core::{AgentKind, AgentTransport, AppConfig, PluginManifest};

use crate::detect::{all_agent_kinds, detect_connected_transport, ConfigFormat, WindowsEnvDirs};
use crate::inject::{build_json_entry, connect_agent_with_env};
use crate::jsonc::parse_jsonc;
use crate::registry::{agent_spec_with_config, AgentSpec};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealAction {
    /// Legacy config: client is connected on disk but `connected` was never recorded.
    MarkConnected,
    /// The client entry was missing or stale and has been rewritten.
    Rewritten(String),
    /// Healing was attempted but failed with the given error message.
    Failed(String),
}

pub(crate) fn waystone_entry_matches(
    spec: &AgentSpec,
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
) -> bool {
    let Ok(raw_file) = std::fs::read_to_string(&spec.config_path) else {
        return false;
    };
    let raw = raw_file.trim_start_matches('\u{feff}');
    match spec.format {
        ConfigFormat::Toml => {
            let Ok(doc) = raw.parse::<DocumentMut>() else {
                return false;
            };
            let Some(entry) = doc
                .get(spec.root_key)
                .and_then(|t| t.as_table_like())
                .and_then(|t| {
                    t.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                        .map(|(_, v)| v)
                })
                .and_then(|v| v.as_table_like())
            else {
                return false;
            };
            if entry.get("disabled").and_then(|v| v.as_bool()) == Some(true)
                || entry.get("enabled").and_then(|v| v.as_bool()) == Some(false)
            {
                return false;
            }
            match transport {
                AgentTransport::Http => {
                    entry.get("url").and_then(|v| v.as_str())
                        == Some(format!("http://127.0.0.1:{port}/mcp").as_str())
                }
                AgentTransport::Stdio => {
                    let args_ok = entry
                        .get("args")
                        .and_then(|v| v.as_value())
                        .and_then(|v| v.as_array())
                        .is_some_and(|arr| {
                            arr.len() == 1 && arr.get(0).and_then(|x| x.as_str()) == Some("stdio")
                        });
                    entry.get("command").and_then(|v| v.as_str())
                        == Some(exe_path.to_string_lossy().as_ref())
                        && args_ok
                }
            }
        }
        ConfigFormat::Yaml => {
            let Ok(val) = serde_yaml::from_str::<serde_yaml::Value>(raw) else {
                return false;
            };
            let Some(entry) = val
                .as_mapping()
                .and_then(|m| m.get(serde_yaml::Value::String(spec.root_key.to_string())))
                .and_then(|v| v.as_mapping())
                .and_then(|m| {
                    m.iter().find_map(|(k, v)| {
                        k.as_str()
                            .filter(|s| s.eq_ignore_ascii_case("waystone"))
                            .map(|_| v)
                    })
                })
                .and_then(|v| v.as_mapping())
            else {
                return false;
            };
            if entry
                .get(serde_yaml::Value::String("enabled".into()))
                .and_then(|v| v.as_bool())
                == Some(false)
                || entry
                    .get(serde_yaml::Value::String("disabled".into()))
                    .and_then(|v| v.as_bool())
                    == Some(true)
            {
                return false;
            }
            match transport {
                AgentTransport::Http => {
                    let expected_url = format!("http://127.0.0.1:{port}/mcp");
                    entry
                        .get(serde_yaml::Value::String("url".into()))
                        .and_then(|v| v.as_str())
                        == Some(expected_url.as_str())
                        && entry
                            .get(serde_yaml::Value::String("command".into()))
                            .is_none_or(|v| v.is_null())
                }
                AgentTransport::Stdio => {
                    let expected_cmd = exe_path.to_string_lossy();
                    let args_ok = entry
                        .get(serde_yaml::Value::String("args".into()))
                        .and_then(|v| v.as_sequence())
                        .is_some_and(|seq| {
                            seq.len() == 1 && seq[0].as_str() == Some("stdio")
                        });
                    entry
                        .get(serde_yaml::Value::String("command".into()))
                        .and_then(|v| v.as_str())
                        == Some(expected_cmd.as_ref())
                        && args_ok
                }
            }
        }
        ConfigFormat::Json => {
            let Ok(val) = parse_jsonc(raw) else {
                return false;
            };
            let Some(entry) = val
                .get(spec.root_key)
                .and_then(|v| v.as_object())
                .and_then(|m| {
                    m.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                        .map(|(_, v)| v)
                })
            else {
                return false;
            };
            *entry == build_json_entry(kind, exe_path, port, transport)
        }
    }
}

/// Startup self-heal: restores or updates the Waystone entry of every client the user
/// connected (`AgentPreference::connected == Some(true)`) when it is missing or stale
/// (changed port, moved executable). Clients with `connected == Some(false)` are never touched.
pub fn heal_connected_agents_with_env(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    exe_path: &Path,
    env: &WindowsEnvDirs,
) -> Vec<(AgentKind, HealAction)> {
    let mut out = Vec::new();
    let port = config.effective_port();
    for kind in all_agent_kinds() {
        let spec = agent_spec_with_config(kind, config, env);
        let pref = config.agent_prefs.get(kind.as_str());
        let detected =
            detect_connected_transport(&spec.config_path, spec.root_key, spec.format);
        match (pref.and_then(|p| p.connected), detected) {
            (None, Some(_)) => out.push((kind, HealAction::MarkConnected)),
            (Some(true), det) => {
                let transport = det
                    .or(pref.map(|p| p.transport))
                    .unwrap_or(AgentTransport::Http);
                let stale = det.is_none()
                    || !waystone_entry_matches(&spec, kind, exe_path, port, transport);
                if !stale {
                    continue;
                }
                let present = spec.config_path.exists()
                    || spec.config_path.parent().is_some_and(|p| p.exists());
                if !present {
                    continue;
                }
                let reason = if det.is_none() {
                    "entry missing, restored"
                } else {
                    "entry out of date, updated"
                };
                match connect_agent_with_env(
                    kind,
                    exe_path,
                    port,
                    transport,
                    config,
                    enabled_plugins,
                    env,
                ) {
                    Ok(()) => out.push((kind, HealAction::Rewritten(reason.to_string()))),
                    Err(err) => out.push((kind, HealAction::Failed(err.to_string()))),
                }
            }
            _ => {}
        }
    }
    out
}

pub fn heal_connected_agents(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    exe_path: &Path,
) -> Vec<(AgentKind, HealAction)> {
    heal_connected_agents_with_env(config, enabled_plugins, exe_path, &WindowsEnvDirs::from_system())
}
