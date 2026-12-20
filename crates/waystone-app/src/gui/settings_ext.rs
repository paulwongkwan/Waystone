use slint::{ModelRc, VecModel};
use std::rc::Rc;

use crate::gui::ctx::GuiContext;
use crate::gui::helpers::{parse_agent_kind, redact_secrets_for_export};
use crate::gui::{ProfileRow, WaystoneWindow};
use crate::logging;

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

    // Logs viewer
    let ctx_logs = ctx.clone();
    w.on_refresh_app_logs(move || {
        let app_logs = logging::read_recent_app_logs(80);
        let crash_logs = logging::read_recent_crash_logs(40);
        if let Some(w) = ctx_logs.ui_weak.upgrade() {
            w.set_app_logs_text(app_logs.into());
            w.set_crash_logs_text(crash_logs.into());
        }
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
        if ctx_sw.update_config_checked(|cfg| {
            if target == "default" || target.is_empty() {
                cfg.active_profile = None;
            } else if let Some(prof) = cfg.profiles.get(&target).cloned() {
                for (id, &enabled) in &prof.enabled_plugins {
                    cfg.plugins.entry(id.clone()).or_default().enabled = enabled;
                }
                cfg.skill_overrides = prof.skill_overrides;
                cfg.active_profile = Some(target.clone());
            }
        }) {
            if let Some(w) = ctx_sw.ui_weak.upgrade() {
                refresh_profiles_ui(&w, &ctx_sw);
            }
            ctx_sw.gateway.notify_ui_refresh();
            ctx_sw.show_banner(false, format!("Switched to profile '{target}'."));
        }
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
            let mut s = String::from("ts,kind,target,plugin_id,duration_ms,ok,message\n");
            for r in &rows {
                let msg = r.message.replace('"', "\"\"");
                s.push_str(&format!(
                    "\"{}\",\"{}\",\"{}\",\"{}\",{},{},\"{}\"\n",
                    r.ts,
                    r.kind,
                    r.target,
                    r.plugin_id.as_deref().unwrap_or(""),
                    r.duration_ms,
                    r.ok,
                    msg
                ));
            }
            s
        } else {
            serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".into())
        };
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
