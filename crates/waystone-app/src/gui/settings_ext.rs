use anyhow::{bail, Result};
use slint::{ModelRc, VecModel};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;
use waystone_core::{AuditLogEntry, WorkspaceProfile};
use waystone_mcp::McpGateway;

use crate::gui::ctx::GuiContext;
use crate::gui::helpers::{parse_agent_kind, redact_secrets_for_export};
use crate::gui::{ProfileRow, WaystoneWindow};
use crate::logging;

/// Escapes a single CSV field (RFC 4180) and neutralizes spreadsheet formula prefixes (`=`, `+`, `-`, `@`).
pub fn csv_escape_field(raw: &str) -> String {
    let neutralized = if raw.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    let escaped = neutralized.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

pub fn format_audit_rows_csv(rows: &[AuditLogEntry]) -> String {
    let mut s = String::from("ts,kind,target,plugin_id,duration_ms,ok,message\n");
    for r in rows {
        s.push_str(&format!(
            "{},{},{},{},{},{},{}\n",
            csv_escape_field(&r.ts),
            csv_escape_field(&r.kind),
            csv_escape_field(&r.target),
            csv_escape_field(r.plugin_id.as_deref().unwrap_or("")),
            r.duration_ms,
            r.ok,
            csv_escape_field(&r.message)
        ));
    }
    s
}

/// Validates and applies a workspace profile switch through `McpGateway::set_plugin_enabled`
/// so stdio processes stop/start properly and skill overrides are re-applied.
pub async fn apply_profile_switch(gw: &Arc<McpGateway>, name: &str) -> Result<String> {
    let trimmed = name.trim();
    let is_default = trimmed.is_empty() || trimmed == "default";
    let display_name = if is_default { "default" } else { trimmed };

    let cfg_before = gw.config_snapshot();
    let target_profile: Option<WorkspaceProfile> = if is_default {
        cfg_before.profiles.get("default").cloned()
    } else {
        match cfg_before.profiles.get(trimmed).cloned() {
            Some(p) => Some(p),
            None => bail!("Profile '{trimmed}' does not exist."),
        }
    };

    // When leaving the default profile, snapshot it so switching back to "default" restores it cleanly.
    let was_default = cfg_before
        .active_profile
        .as_deref()
        .is_none_or(|p| p.is_empty() || p == "default");
    if !is_default && was_default {
        let default_snap = WorkspaceProfile {
            enabled_plugins: cfg_before
                .plugins
                .iter()
                .map(|(k, v)| (k.clone(), v.enabled))
                .collect(),
            skill_overrides: cfg_before.skill_overrides.clone(),
        };
        gw.update_config(|cfg| {
            cfg.profiles.insert("default".to_string(), default_snap);
        })?;
    }

    if let Some(prof) = target_profile {
        let manifests = gw.all_manifests();
        let mut all_ids: BTreeSet<String> = manifests.iter().map(|m| m.id.clone()).collect();
        all_ids.extend(cfg_before.plugins.keys().cloned());
        all_ids.extend(prof.enabled_plugins.keys().cloned());

        let mut errors = Vec::new();
        for id in all_ids {
            let default_enabled = manifests
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.default_enabled)
                .unwrap_or(false);
            let currently_enabled = cfg_before.is_plugin_enabled(&id, default_enabled);
            let want_enabled = prof.enabled_plugins.get(&id).copied().unwrap_or(false);
            if want_enabled != currently_enabled {
                if let Err(err) = gw.set_plugin_enabled(&id, want_enabled).await {
                    errors.push(format!("{id}: {err}"));
                }
            }
        }

        gw.update_config(|cfg| {
            cfg.skill_overrides = prof.skill_overrides;
            cfg.active_profile = if is_default {
                None
            } else {
                Some(display_name.to_string())
            };
        })?;

        let cfg_after = gw.config_snapshot();
        let enabled_ids = gw.enabled_plugin_ids();
        let _ = gw
            .db()
            .apply_skill_overrides_for_enabled_plugins(&cfg_after.skill_overrides, &enabled_ids);
        gw.notify_ui_refresh();

        if !errors.is_empty() {
            bail!(
                "Switched to profile '{display_name}' with errors: {}",
                errors.join("; ")
            );
        }
    } else {
        gw.update_config(|cfg| {
            cfg.active_profile = None;
        })?;
        gw.notify_ui_refresh();
    }

    Ok(display_name.to_string())
}

pub fn refresh_profiles_ui(w: &WaystoneWindow, ctx: &GuiContext) {
    let cfg = ctx.gateway.config_snapshot();
    let active = cfg.active_profile.as_deref().unwrap_or("default");
    let current_enabled = cfg.plugins.values().filter(|p| p.enabled).count() as i32;
    let mut rows = vec![ProfileRow {
        name: "default".into(),
        active: active == "default" || active.is_empty(),
        enabled_count: current_enabled,
    }];
    for (name, prof) in &cfg.profiles {
        if name == "default" {
            continue;
        }
        rows.push(ProfileRow {
            name: name.clone().into(),
            active: active == name,
            enabled_count: prof.enabled_plugins.values().filter(|&&v| v).count() as i32,
        });
    }
    w.set_active_profile(active.into());
    w.set_profiles(ModelRc::from(Rc::new(VecModel::from(rows))));
}

pub fn wire_extended_callbacks(w: &WaystoneWindow, ctx: GuiContext) {
    refresh_profiles_ui(w, &ctx);

    // Logs viewer & opt-in error log toggle
    let ctx_err_toggle = ctx.clone();
    w.on_set_error_log_enabled(move |enabled| {
        if ctx_err_toggle.update_config_checked(|c| {
            c.error_log_enabled = enabled;
        }) {
            logging::set_error_log_enabled(enabled);
            let zh_hk = waystone_core::is_zh_hk(&ctx_err_toggle.gateway.config_snapshot().language);
            if let Some(w) = ctx_err_toggle.ui_weak.upgrade() {
                w.set_setting_error_log_enabled(enabled);
                w.set_error_logs_text(logging::read_recent_error_logs(80).into());
            }
            let msg = if enabled {
                if zh_hk {
                    "已啟用錯誤日誌（寫入 logs/error.log）。"
                } else {
                    "Error log enabled (writing all errors to logs/error.log)."
                }
            } else if zh_hk {
                "已停用錯誤日誌。"
            } else {
                "Error log disabled."
            };
            ctx_err_toggle.show_banner(false, msg);
        } else if let Some(w) = ctx_err_toggle.ui_weak.upgrade() {
            w.set_setting_error_log_enabled(
                ctx_err_toggle.gateway.config_snapshot().error_log_enabled,
            );
        }
    });

    let ctx_logs = ctx.clone();
    w.on_refresh_app_logs(move || {
        let app_logs = logging::read_recent_app_logs(80);
        let error_logs = logging::read_recent_error_logs(80);
        let crash_logs = logging::read_recent_crash_logs(40);
        if let Some(w) = ctx_logs.ui_weak.upgrade() {
            w.set_app_logs_text(app_logs.into());
            w.set_error_logs_text(error_logs.into());
            w.set_crash_logs_text(crash_logs.into());
        }
    });

    let ctx_clear_err = ctx.clone();
    w.on_clear_error_logs(move || match logging::clear_error_log() {
        Ok(()) => {
            if let Some(w) = ctx_clear_err.ui_weak.upgrade() {
                w.set_error_logs_text("".into());
            }
            ctx_clear_err.show_banner(false, "Error log cleared.");
        }
        Err(err) => ctx_clear_err.show_banner(true, format!("Failed to clear error log: {err}")),
    });

    let ctx_clear = ctx.clone();
    w.on_clear_crash_logs(move || match logging::clear_crash_log() {
        Ok(()) => {
            if let Some(w) = ctx_clear.ui_weak.upgrade() {
                w.set_crash_logs_text("".into());
            }
            ctx_clear.show_banner(false, "Crash log cleared.");
        }
        Err(err) => ctx_clear.show_banner(true, format!("Failed to clear crash log: {err}")),
    });

    // Config Backup / Restore
    let ctx_bak = ctx.clone();
    w.on_export_config_backup(move || {
        let cfg_path = waystone_core::AppConfig::config_path();
        let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
        let out = logging::logs_dir()
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join(format!("config-backup-{ts}.toml"));
        match std::fs::read_to_string(&cfg_path) {
            Ok(raw) => {
                let safe = redact_secrets_for_export(&raw);
                if let Some(parent) = out.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match std::fs::write(&out, safe) {
                    Ok(()) => {
                        let _ = crate::platform::open_folder(
                            out.parent().unwrap_or_else(|| std::path::Path::new(".")),
                        );
                        ctx_bak.show_banner(
                            false,
                            format!("Exported config backup: {}", out.display()),
                        );
                    }
                    Err(err) => {
                        ctx_bak.show_banner(true, format!("Failed writing backup: {err}"))
                    }
                }
            }
            Err(err) => ctx_bak.show_banner(true, format!("Failed reading config: {err}")),
        }
    });

    let ctx_imp = ctx.clone();
    w.on_import_config_backup(move |path_str| {
        let path = std::path::PathBuf::from(path_str.trim());
        match waystone_core::AppConfig::load_from_path(&path) {
            Ok(loaded) => {
                if ctx_imp.update_config_checked(|cfg| {
                    cfg.plugins = loaded.plugins;
                    cfg.agent_prefs = loaded.agent_prefs;
                    cfg.watched_skill_dirs = loaded.watched_skill_dirs;
                    cfg.skill_overrides = loaded.skill_overrides;
                }) {
                    ctx_imp.gateway.notify_ui_refresh();
                    ctx_imp.show_banner(false, "Imported config backup.");
                }
            }
            Err(err) => ctx_imp.show_banner(true, format!("Invalid config backup: {err}")),
        }
    });

    // Workspace Profiles
    let ctx_sw = ctx.clone();
    w.on_switch_profile(move |name| {
        let target = name.trim().to_string();
        let c = ctx_sw.clone();
        let rt = c.rt.clone();
        rt.spawn(async move {
            let res = apply_profile_switch(&c.gateway, &target).await;
            let ui_weak = c.ui_weak.clone();
            let c_ui = c.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui_weak.upgrade() {
                    refresh_profiles_ui(&w, &c_ui);
                }
                match res {
                    Ok(active_name) => {
                        c_ui.show_banner(false, format!("Switched to profile '{active_name}'."));
                    }
                    Err(err) => {
                        c_ui.show_banner(true, format!("Profile switch failed: {err}"));
                    }
                }
            });
        });
    });

    let ctx_cr = ctx.clone();
    w.on_create_profile(move |name| {
        let target = name.trim().to_string();
        if target.is_empty() || target == "default" {
            return;
        }
        if ctx_cr.update_config_checked(|cfg| {
            let enabled_plugins = cfg
                .plugins
                .iter()
                .map(|(k, v)| (k.clone(), v.enabled))
                .collect();
            let prof = waystone_core::WorkspaceProfile {
                enabled_plugins,
                skill_overrides: cfg.skill_overrides.clone(),
            };
            cfg.profiles.insert(target.clone(), prof);
            cfg.active_profile = Some(target.clone());
        }) {
            if let Some(w) = ctx_cr.ui_weak.upgrade() {
                refresh_profiles_ui(&w, &ctx_cr);
            }
            ctx_cr.show_banner(false, format!("Saved profile '{target}'."));
        }
    });

    let ctx_del = ctx.clone();
    w.on_delete_profile(move |name| {
        let target = name.trim().to_string();
        if ctx_del.update_config_checked(|cfg| {
            cfg.profiles.remove(&target);
            if cfg.active_profile.as_deref() == Some(target.as_str()) {
                cfg.active_profile = None;
            }
        }) {
            if let Some(w) = ctx_del.ui_weak.upgrade() {
                refresh_profiles_ui(&w, &ctx_del);
            }
        }
    });

    // Audit Log export & copy
    let ctx_aud = ctx.clone();
    w.on_export_audit_log(move |fmt| {
        let rows = ctx_aud.gateway.db().recent_audit_logs(500).unwrap_or_default();
        let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
        let ext = if fmt.eq_ignore_ascii_case("csv") {
            "csv"
        } else {
            "json"
        };
        let out = logging::logs_dir().join(format!("audit-export-{ts}.{ext}"));
        let body = if ext == "csv" {
            format_audit_rows_csv(&rows)
        } else {
            serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".into())
        };
        if let Some(parent) = out.parent() {
            if let Err(err) = std::fs::create_dir_all(parent) {
                ctx_aud.show_banner(true, format!("Audit export failed: {err}"));
                return;
            }
        }
        match std::fs::write(&out, body) {
            Ok(()) => {
                let _ = crate::platform::open_folder(
                    out.parent().unwrap_or_else(|| std::path::Path::new(".")),
                );
                ctx_aud.show_banner(false, format!("Exported audit log: {}", out.display()));
            }
            Err(err) => ctx_aud.show_banner(true, format!("Audit export failed: {err}")),
        }
    });

    let ctx_copy = ctx.clone();
    w.on_copy_audit_row(move |text| {
        ctx_copy.copy_to_clipboard_checked(&text, "Copied audit entry.");
    });

    // Agent custom config path override
    let ctx_agent = ctx.clone();
    w.on_set_agent_config_path(move |agent_id, custom_path| {
        let Some(kind) = parse_agent_kind(agent_id.as_str()) else {
            return;
        };
        let trimmed = custom_path.trim().to_string();
        if ctx_agent.update_config_checked(|cfg| {
            let pref = cfg.agent_prefs.entry(kind.as_str().to_string()).or_default();
            pref.config_path_override = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
        }) {
            ctx_agent.gateway.notify_ui_refresh();
            ctx_agent.show_banner(false, format!("Updated config path for {}.", kind.display_name()));
        }
    });

    // OAuth refresh trigger
    w.on_refresh_plugin_oauth(move |plugin_id| {
        let c = ctx.clone();
        let rt = c.rt.clone();
        let pid = plugin_id.to_string();
        rt.spawn(async move {
            match c.gateway.start_plugin_oauth(&pid).await {
                Ok(url) => {
                    let _ = crate::platform::open_url(&url);
                    c.show_banner(false, format!("Opened OAuth refresh flow for {pid}."));
                }
                Err(err) => c.show_banner(true, format!("OAuth refresh failed for {pid}: {err}")),
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use waystone_core::{AppConfig, Database, SecretVault};

    #[test]
    fn csv_export_escapes_all_fields_and_neutralizes_formulas() {
        let rows = vec![AuditLogEntry {
            id: 1,
            ts: "2026-12-26T00:00:00Z".into(),
            kind: "=HYPERLINK(\"http://evil\")".into(),
            target: "+cmd|'/c calc'".into(),
            plugin_id: Some("-plugin,\"bad\"".into()),
            duration_ms: 42,
            ok: true,
            message: "@SUM(A1:A2), \"quoted\"".into(),
        }];
        let csv = format_audit_rows_csv(&rows);
        let data_line = csv.lines().nth(1).unwrap();
        assert!(data_line.contains("\"'=HYPERLINK(\"\"http://evil\"\")\""));
        assert!(data_line.contains("\"'+cmd|'/c calc'\""));
        assert!(data_line.contains("\"'-plugin,\"\"bad\"\"\""));
        assert!(data_line.contains("\"'@SUM(A1:A2), \"\"quoted\"\"\""));
    }

    #[tokio::test]
    async fn apply_profile_switch_validates_transitions_and_restores_default() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.enc")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.plugins.entry("desktop-pilot".into()).or_default().enabled = true;
        cfg.profiles.insert(
            "empty".into(),
            WorkspaceProfile {
                enabled_plugins: BTreeMap::new(),
                skill_overrides: BTreeMap::new(),
            },
        );
        let gw = McpGateway::new(db, cfg, vault).unwrap();
        assert!(gw.enabled_plugin_ids().contains(&"desktop-pilot".to_string()));

        // Missing profile must fail
        assert!(apply_profile_switch(&gw, "nonexistent").await.is_err());

        // Switching to "empty" disables "desktop-pilot" and snapshots "default"
        let switched = apply_profile_switch(&gw, "empty").await.unwrap();
        assert_eq!(switched, "empty");
        assert!(!gw.enabled_plugin_ids().contains(&"desktop-pilot".to_string()));
        assert_eq!(gw.config_snapshot().active_profile.as_deref(), Some("empty"));

        // Switching back to "default" restores "desktop-pilot" and clears active_profile
        let back = apply_profile_switch(&gw, "default").await.unwrap();
        assert_eq!(back, "default");
        assert!(gw.enabled_plugin_ids().contains(&"desktop-pilot".to_string()));
        assert_eq!(gw.config_snapshot().active_profile, None);
    }
}
