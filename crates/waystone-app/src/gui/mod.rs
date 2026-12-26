pub mod approval;
pub mod ctx;
pub mod doctor;
pub mod helpers;
pub mod settings_ext;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use tokio::runtime::Handle;
use tokio::sync::broadcast;
use waystone_agents::{
    connect_agent, detect_all_agents, disconnect_agent, router_token_estimates,
    sync_connected_agent_routers,
};
use waystone_core::{
    custom_data_dir_override, is_zh_hk, set_custom_data_dir, waystone_data_dir, AgentGuidanceMode,
    AgentTransport, AuthMode, PluginManifest, PluginRuntime, SkillDetail,
};
use waystone_mcp::{
    detect_chrome_path, is_write_or_destructive_tool, launch_in_chrome,
    parse_google_oauth_client_json, sample_arguments_from_schema, McpGateway,
    PluginAuthRequirement,
};
use waystone_skills::{
    add_or_sync_skill_link_with_progress, import_json_catalog, project_skill_to_all_targets,
    remove_watched_directory, sync_all_active_skill_projections, sync_skill_directories,
    unproject_all_for_skill, update_all_linked_skills_with_progress,
    update_single_skill_with_token, SkillFilter, SkillListQuery, SkillWatcherHandle, SortBy,
};

use crate::platform::{
    copy_to_clipboard, current_working_set_mb, is_window_minimized, open_folder,
    restore_and_focus_window, set_autostart,
};
use crate::tray::{spawn_system_tray, TrayEvent, TrayMenuState};
use crate::updater::{
    check_for_updates, download_and_verify_installer, launch_installer, UpdateCheckResult,
    UpdateInfo,
};
use crate::CURRENT_RELEASE_VERSION;

pub use waystone_ui::*;

pub fn run_gui(
    gateway: Arc<McpGateway>,
    rt_handle: Handle,
    mut show_rx: broadcast::Receiver<()>,
    mut oauth_rx: broadcast::Receiver<String>,
    skill_watcher: Option<Arc<SkillWatcherHandle>>,
    start_minimized: bool,
) -> anyhow::Result<()> {
    let ui = WaystoneWindow::new()?;
    let initial_cfg = gateway.config_snapshot();
    let initial_zh_hk = is_zh_hk(&initial_cfg.language);
    ui.invoke_apply_platform(cfg!(target_os = "macos"), cfg!(target_os = "linux"));
    ui.invoke_apply_theme(initial_cfg.dark_mode);
    ui.invoke_apply_language(initial_zh_hk);
    ui.set_app_version(CURRENT_RELEASE_VERSION.into());
    sync_skill_dropdown_labels(&ui, initial_zh_hk);
    let selected_tags: Arc<Mutex<BTreeSet<String>>> = Arc::new(Mutex::new(BTreeSet::new()));
    let pending_enable_plugin: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let latest_update: Arc<Mutex<Option<UpdateInfo>>> = Arc::new(Mutex::new(None));

    // Setup System Tray + instant event-loop wakeup thread
    let (tray_tx, tray_rx) = mpsc::channel::<TrayEvent>();
    let gw_tray_state = Arc::clone(&gateway);
    let tray_handle = Arc::new(spawn_system_tray(tray_tx, move || {
        let cfg = gw_tray_state.config_snapshot();
        TrayMenuState {
            port: cfg.effective_port(),
            launch_on_startup: cfg.launch_on_startup,
            minimize_to_tray: cfg.minimize_to_tray,
            dark_mode: cfg.dark_mode,
            zh_hk: is_zh_hk(&cfg.language),
        }
    }));

    // Listen for single-instance `POST /app/show` requests to restore & focus window
    {
        let ui_weak_show = ui.as_weak();
        rt_handle.spawn(async move {
            while let Ok(()) = show_rx.recv().await {
                let w_copy = ui_weak_show.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    restore_and_focus_window(&w_copy);
                });
            }
        });
    }

    // Close button hides window to tray if minimize_to_tray is enabled
    {
        let gw_close = Arc::clone(&gateway);
        let rt_close = rt_handle.clone();
        let ui_weak = ui.as_weak();
        let th_close = Arc::clone(&tray_handle);
        ui.window().on_close_requested(move || {
            if gw_close.config_snapshot().minimize_to_tray {
                if let Some(w) = ui_weak.upgrade() {
                    let _ = w.hide();
                }
                slint::CloseRequestResponse::KeepWindowShown
            } else {
                th_close.remove();
                rt_close.block_on(gw_close.shutdown_all());
                let _ = slint::quit_event_loop();
                slint::CloseRequestResponse::HideWindow
            }
        });
    }

    // Intercept Minimize button (`IsIconic` on Windows) and hide cleanly to system tray
    let _minimize_to_tray_timer = {
        let gw_min = Arc::clone(&gateway);
        let ui_weak_min = ui.as_weak();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(200),
            move || {
                if gw_min.config_snapshot().minimize_to_tray && is_window_minimized() {
                    if let Some(w) = ui_weak_min.upgrade() {
                        let _ = w.hide();
                    }
                }
            },
        );
        timer
    };

    // Helper closures to refresh all UI sections cleanly
    let refresh_dashboard = {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let ui_weak = ui.as_weak();
        move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let cfg = gw.config_snapshot();
            let agents = detect_all_agents(&cfg);
            let installed_agents = agents.iter().filter(|a| a.installed).count() as i32;
            let connected_agents = agents.iter().filter(|a| a.connected).count() as i32;

            let all_manifests = gw.all_manifests();
            let enabled_ids = gw.enabled_plugin_ids();
            let tools_count = gw.db().count_tools_for_plugins(&enabled_ids).unwrap_or(0) as i32;
            let running_children = rt.block_on(gw.running_stdio_count()) as i32;
            let stats = gw.skills().get_stats().ok();
            let ram_mb = current_working_set_mb();
            let chrome = detect_chrome_path(cfg.chrome_path.as_deref())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Not found (will use default browser)".into());

            let exe = std::env::current_exe().unwrap_or_else(|_| {
                PathBuf::from(if cfg!(windows) { "waystone.exe" } else { "waystone" })
            });
            w.set_gateway_url(format!("http://127.0.0.1:{}", cfg.effective_port()).into());
            w.set_mcp_stdio_command(format!("{} stdio", exe.display()).into());
            w.set_ram_usage_mb(format!("{ram_mb:.1} MB").into());
            w.set_installed_agents_count(installed_agents);
            w.set_connected_agents_count(connected_agents);
            w.set_enabled_plugins_count(enabled_ids.len() as i32);
            w.set_total_plugins_count(all_manifests.len() as i32);
            w.set_running_children_count(running_children);
            w.set_indexed_tools_count(tools_count);
            w.set_indexed_skills_count(stats.as_ref().map(|s| s.total_skills as i32).unwrap_or(0));
            w.set_enabled_skills_count(stats.as_ref().map(|s| s.available_skills as i32).unwrap_or(0));
            w.set_skill_owners_count(stats.as_ref().map(|s| s.total_owners as i32).unwrap_or(0));
            w.set_detected_chrome_status(chrome.into());

            w.set_onboarding_dismissed(cfg.onboarding_dismissed);
            w.set_running_port(cfg.effective_port() as i32);
            let enabled_manifests = gw.enabled_manifests();
            let est = router_token_estimates(&cfg, &enabled_manifests);
            w.set_guidance_skill_stub_tokens(est.skill_always_on as i32);
            w.set_guidance_skill_full_tokens(est.skill_on_demand as i32);
            w.set_guidance_rule_tokens(est.rule_always_on as i32);
            w.set_active_data_dir(waystone_data_dir().to_string_lossy().into_owned().into());

            let logs = gw.db().recent_audit_logs(60).unwrap_or_default();
            let audit_rows: Vec<AuditRow> = logs
                .into_iter()
                .map(|l| AuditRow {
                    ts: chrono::DateTime::parse_from_rfc3339(&l.ts)
                        .map(|d| d.with_timezone(&chrono::Local).format("%m-%d %H:%M:%S").to_string())
                        .unwrap_or(l.ts)
                        .into(),
                    kind: l.kind.into(),
                    target: l.target.into(),
                    plugin: l.plugin_id.unwrap_or_default().into(),
                    duration_ms: l.duration_ms as i32,
                    ok: l.ok,
                    message: l.message.into(),
                })
                .collect();
            w.set_audit_logs(ModelRc::new(VecModel::from(audit_rows)));
        }
    };

    // Settings form is (re)loaded only at startup, after Save and when Settings is opened, so
    // unsaved edits are never overwritten by unrelated refreshes.
    let load_settings_form = {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let cfg = gw.config_snapshot();
            w.set_setting_port(cfg.port.to_string().into());
            w.set_setting_idle_secs(cfg.idle_timeout_secs.to_string().into());
            w.set_setting_minimize_to_tray(cfg.minimize_to_tray);
            w.set_setting_launch_on_startup(cfg.launch_on_startup);
            w.set_setting_auto_check_updates(cfg.auto_check_updates);
            w.set_setting_require_mutating_approval(cfg.require_mutating_tool_approval);
            w.set_setting_allow_private_remote_mcp(cfg.allow_private_remote_mcp);
            w.set_setting_error_log_enabled(cfg.error_log_enabled);
            w.set_setting_chrome_path(cfg.chrome_path.unwrap_or_default().into());
            w.set_setting_data_dir(custom_data_dir_override().unwrap_or_default().into());
        }
    };

    let refresh_agents = {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let cfg = gw.config_snapshot();
            let show_all = w.get_show_undetected_agents();
            let list = detect_all_agents(&cfg);
            let rows: Vec<AgentRow> = list
                .into_iter()
                .filter(|a| show_all || a.installed || a.connected)
                .map(|a| AgentRow {
                    id: a.kind.as_str().into(),
                    display_name: a.display_name.into(),
                    installed: a.installed,
                    connected: a.connected,
                    config_path: a.config_path.into(),
                    transport: match a.transport {
                        AgentTransport::Http => "http".into(),
                        AgentTransport::Stdio => "stdio".into(),
                    },
                    endpoint_url: a.endpoint_url.into(),
                    stdio_command: a.stdio_command.into(),
                    router_skill_installed: a.router_skill_installed,
                    router_skill_supported: a.router_skill_supported,
                    router_rule_installed: a.router_rule_installed,
                    router_rule_supported: a.router_rule_supported,
                    guidance_mode: a.guidance_mode.as_str().into(),
                    detection_reason: a.detection_reason.into(),
                })
                .collect();
            w.set_agents(ModelRc::new(VecModel::from(rows)));
        }
    };

    let refresh_plugins = {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let ui_weak = ui.as_weak();
        move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let search = w.get_plugin_search().to_string().to_lowercase();
            let kind = w.get_plugin_filter_kind().to_string();
            let states = rt.block_on(gw.plugin_states());

            let to_row = |s: waystone_mcp::PluginRuntimeState| {
                let runtime_label = match &s.manifest.runtime {
                    PluginRuntime::Builtin => "Built-in",
                    PluginRuntime::Stdio { command, .. } if command == "npx" || command == "uvx" => {
                        "Stdio (npx/uvx)"
                    }
                    PluginRuntime::Stdio { .. } => "Stdio",
                    PluginRuntime::RemoteHttp { .. } => "Remote",
                };
                let has_secret_key = matches!(
                    &s.manifest.runtime,
                    PluginRuntime::RemoteHttp {
                        auth_mode: AuthMode::OAuth2 { .. }
                            | AuthMode::BearerSecret { .. }
                            | AuthMode::HeaderSecret { .. },
                        ..
                    }
                ) || matches!(&s.manifest.runtime, PluginRuntime::Stdio { env_keys, .. } if !env_keys.is_empty());

                let source_url = s
                    .manifest
                    .source_url
                    .clone()
                    .or_else(|| s.manifest.setup_url.clone())
                    .or_else(|| match &s.manifest.runtime {
                        PluginRuntime::RemoteHttp { url, .. } => Some(url.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();

                PluginRow {
                    id: s.manifest.id.clone().into(),
                    name: s.manifest.name.into(),
                    description: s.manifest.description.into(),
                    category: s.manifest.category.into(),
                    runtime_label: runtime_label.into(),
                    enabled: s.enabled,
                    custom: s.manifest.custom,
                    keep_warm: s.keep_warm,
                    running: s.running,
                    runtime_found: s.runtime_found,
                    requires_oauth: s.requires_oauth,
                    oauth_signed_in: s.oauth_signed_in,
                    has_secret_key,
                    secret_required: s.manifest.secret_required,
                    secret_configured: s.secret_configured,
                    has_setup_instructions: s.manifest.setup_instructions.is_some(),
                    is_filesystem: s.manifest.id == "filesystem",
                    indexed_tools: s.indexed_tools as i32,
                    bundled_skills: s.manifest.bundled_skill_names.len() as i32,
                    source_url: source_url.into(),
                    last_error: s.last_error.unwrap_or_default().into(),
                    read_only: s.read_only_mode,
                    disabled_tools_count: s.disabled_tools_count as i32,
                    active_oauth_account: s.active_oauth_account.unwrap_or_default().into(),
                }
            };

            let cmp_plugin = |a: &PluginRow, b: &PluginRow| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.id.to_lowercase().cmp(&b.id.to_lowercase()))
            };
            let all_rows: Vec<PluginRow> = states.into_iter().map(to_row).collect();
            let mut active_rows: Vec<PluginRow> =
                all_rows.iter().filter(|r| r.enabled).cloned().collect();
            active_rows.sort_by(cmp_plugin);
            let mut filtered_rows: Vec<PluginRow> = all_rows
                .into_iter()
                .filter(|r| {
                    let matches_search = search.is_empty()
                        || r.id.to_lowercase().contains(&search)
                        || r.name.to_lowercase().contains(&search)
                        || r.description.to_lowercase().contains(&search);
                    let matches_kind = match kind.as_str() {
                        "Local (npx/uvx)" => {
                            r.runtime_label == "Stdio (npx/uvx)"
                                || r.runtime_label == "Stdio"
                                || r.runtime_label == "Built-in"
                        }
                        "Remote / OAuth" => r.runtime_label == "Remote",
                        "Custom" => r.custom,
                        _ => true,
                    };
                    matches_search && matches_kind
                })
                .collect();
            filtered_rows.sort_by(cmp_plugin);

            w.set_active_plugins(ModelRc::new(VecModel::from(active_rows)));
            w.set_plugins(ModelRc::new(VecModel::from(filtered_rows)));
        }
    };

    let refresh_skills = {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        let tags_state = Arc::clone(&selected_tags);
        move || {
            let Some(w) = ui_weak.upgrade() else { return };
            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
            let sort_sel = w.get_skill_sort_by().to_string();
            let (filter, has_filters) = {
                let guard = tags_state.lock().unwrap_or_else(|e| e.into_inner());
                current_skill_filter(&w, &guard)
            };
            w.set_skill_has_active_filters(has_filters);
            let list_q = SkillListQuery {
                filter: filter.clone(),
                sort: if matches!(sort_sel.as_str(), "Usage" | "使用次數") {
                    SortBy::Usage
                } else {
                    SortBy::Name
                },
                order: None,
                page: 1,
                page_size: 100,
            };

            if let Ok(list) = gw.skills().list_skills(&list_q) {
                let first_qname = list.items.first().map(|s| s.qualified_name.clone());
                let rows: Vec<SkillRow> = list
                    .items
                    .into_iter()
                    .map(|s| SkillRow {
                        qualified_name: s.qualified_name.into(),
                        name: s.name.into(),
                        owner: s.owner.into(),
                        description: s.description.into(),
                        category: s
                            .category
                            .unwrap_or_else(|| {
                                if zh_hk { "未分類" } else { "Uncategorized" }.into()
                            })
                            .into(),
                        tags_csv: s.tags.join(", ").into(),
                        source_url: s.source_url.unwrap_or_default().into(),
                        available: s.available,
                        usage_count: s.usage_count as i32,
                    })
                    .collect();
                w.set_skills(ModelRc::new(VecModel::from(rows)));

                if w.get_selected_skill_qname().is_empty() {
                    if let Some(qname) = first_qname {
                        if let Ok(Some(detail)) = gw.skills().get_skill(&qname, true, false) {
                            apply_selected_skill_detail(&w, &detail, zh_hk);
                        }
                    }
                } else {
                    let selected_qname = w.get_selected_skill_qname().to_string();
                    if let Ok(Some(detail)) = gw.skills().get_skill(&selected_qname, true, false) {
                        apply_selected_skill_detail(&w, &detail, zh_hk);
                    }
                }
            }

            let watched: Vec<SharedString> = gw
                .config_snapshot()
                .watched_skill_dirs
                .into_iter()
                .map(SharedString::from)
                .collect();
            w.set_watched_skill_dirs(ModelRc::new(VecModel::from(watched)));
            if let Ok(st) = gw.skills().get_stats() {
                w.set_indexed_skills_count(st.total_skills as i32);
                w.set_enabled_skills_count(st.available_skills as i32);
            }
            w.set_linked_skill_count(gw.config_snapshot().linked_skill_urls.len() as i32);

            if let Ok(facets) = gw.skills().get_facets(&filter) {
                w.set_skill_total_matching(facets.total_matching as i32);
                w.set_skill_uncategorized_count(facets.uncategorized_count as i32);

                let selected_set = tags_state.lock().unwrap_or_else(|e| e.into_inner());
                let tag_rows: Vec<FacetTagRow> = facets
                    .tags
                    .into_iter()
                    .take(15)
                    .map(|t| FacetTagRow {
                        selected: selected_set.contains(&t.name),
                        name: t.name.into(),
                        count: t.count as i32,
                    })
                    .collect();
                w.set_skill_tag_facets(ModelRc::new(VecModel::from(tag_rows)));
            }

            // Populate unfiltered category and owner dropdown options
            if let Ok(all_facets) = gw.skills().get_facets(&SkillFilter::default()) {
                let mut cats: Vec<SharedString> = if zh_hk {
                    vec!["所有分類".into(), "未分類".into()]
                } else {
                    vec!["All Categories".into(), "Uncategorized".into()]
                };
                let mut cat_names: Vec<String> =
                    all_facets.categories.into_iter().map(|c| c.name).collect();
                cat_names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
                for name in cat_names {
                    cats.push(name.into());
                }
                w.set_skill_categories(ModelRc::new(VecModel::from(cats)));

                let mut owners: Vec<SharedString> = if zh_hk {
                    vec!["所有作者".into()]
                } else {
                    vec!["All Owners".into()]
                };
                let mut owner_names: Vec<String> =
                    all_facets.owners.into_iter().map(|o| o.name).collect();
                owner_names
                    .sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
                for name in owner_names {
                    owners.push(name.into());
                }
                w.set_skill_owners(ModelRc::new(VecModel::from(owners)));
            }
        }
    };

    // Initial UI population
    load_settings_form();
    if let Some(msg) = waystone_core::take_last_load_error() {
        set_banner(&ui, true, msg);
    }
    refresh_dashboard();
    refresh_agents();
    refresh_plugins();
    refresh_skills();

    // Dispatch all tray menu events cleanly on the Slint UI event loop
    {
        let ui_weak_tray = ui.as_weak();
        let gw_tray = Arc::clone(&gateway);
        let rt_quit = rt_handle.clone();
        let th_quit = Arc::clone(&tray_handle);
        let rd_tray = refresh_dashboard.clone();
        let ra_tray = refresh_agents.clone();
        let rp_tray = refresh_plugins.clone();
        let rs_tray = refresh_skills.clone();
        std::thread::Builder::new()
            .name("waystone-tray-dispatch".into())
            .spawn(move || {
                while let Ok(ev) = tray_rx.recv() {
                    match ev {
                        TrayEvent::ShowWindow => {
                            let w_copy = ui_weak_tray.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                restore_and_focus_window(&w_copy);
                            });
                        }
                        TrayEvent::OpenTab(tab) => {
                            let w_copy = ui_weak_tray.clone();
                            let rd_c = rd_tray.clone();
                            let ra_c = ra_tray.clone();
                            let rp_c = rp_tray.clone();
                            let rs_c = rs_tray.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = w_copy.upgrade() {
                                    w.set_active_tab(tab);
                                }
                                match tab {
                                    0 | 1 => rp_c(),
                                    2 => {
                                        ra_c();
                                        rd_c();
                                    }
                                    3 => {
                                        rs_c();
                                        rd_c();
                                    }
                                    _ => {
                                        rd_c();
                                        ra_c();
                                        rp_c();
                                        rs_c();
                                    }
                                }
                                restore_and_focus_window(&w_copy);
                            });
                        }
                        TrayEvent::ToggleLaunchOnStartup => {
                            let cfg_now = gw_tray.config_snapshot();
                            let next = !cfg_now.launch_on_startup;
                            let zh_hk = is_zh_hk(&cfg_now.language);
                            let reg_res = if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                                set_autostart(next)
                            } else {
                                Ok(())
                            };
                            match reg_res {
                                Ok(()) => {
                                    let save_res = gw_tray.update_config(|c| c.launch_on_startup = next);
                                    th_quit.refresh();
                                    let w_copy = ui_weak_tray.clone();
                                    let rd_c = rd_tray.clone();
                                    let _ = slint::invoke_from_event_loop(move || {
                                        rd_c();
                                        if let Some(w) = w_copy.upgrade() {
                                            match save_res {
                                                Ok(_) => {
                                                    let msg = if cfg!(target_os = "macos") {
                                                        match (next, zh_hk) {
                                                            (true, true) => "已啟用登入時自動啟動。",
                                                            (true, false) => "Start at Login enabled.",
                                                            (false, true) => "已停用登入時自動啟動。",
                                                            (false, false) => "Start at Login disabled.",
                                                        }
                                                    } else if cfg!(target_os = "linux") {
                                                        match (next, zh_hk) {
                                                            (true, true) => "已啟用登入 Linux 時自動啟動。",
                                                            (true, false) => "Start on Linux Login enabled.",
                                                            (false, true) => "已停用登入 Linux 時自動啟動。",
                                                            (false, false) => "Start on Linux Login disabled.",
                                                        }
                                                    } else {
                                                        match (next, zh_hk) {
                                                            (true, true) => "已啟用隨 Windows 開機啟動。",
                                                            (true, false) => "Start with Windows enabled.",
                                                            (false, true) => "已停用隨 Windows 開機啟動。",
                                                            (false, false) => "Start with Windows disabled.",
                                                        }
                                                    };
                                                    set_banner(&w, false, msg);
                                                }
                                                Err(err) => {
                                                    set_banner(
                                                        &w,
                                                        true,
                                                        format!("Failed to save startup setting: {err}"),
                                                    );
                                                }
                                            }
                                        }
                                    });
                                }
                                Err(err) => {
                                    let w_copy = ui_weak_tray.clone();
                                    let msg = err.to_string();
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(w) = w_copy.upgrade() {
                                            let text = if zh_hk {
                                                format!("無法更新開機啟動設定：{msg}")
                                            } else {
                                                format!("Failed to update startup setting: {msg}")
                                            };
                                            set_banner(&w, true, text);
                                        }
                                    });
                                }
                            }
                        }
                        TrayEvent::ToggleMinimizeToTray => {
                            let cfg_now = gw_tray.config_snapshot();
                            let next = !cfg_now.minimize_to_tray;
                            let zh_hk = is_zh_hk(&cfg_now.language);
                            let save_res = gw_tray.update_config(|c| c.minimize_to_tray = next);
                            th_quit.refresh();
                            let w_copy = ui_weak_tray.clone();
                            let rd_c = rd_tray.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                rd_c();
                                if let Some(w) = w_copy.upgrade() {
                                    match save_res {
                                        Ok(_) => {
                                            let msg = if cfg!(target_os = "macos") {
                                                match (next, zh_hk) {
                                                    (true, true) => "已啟用最小化至選單列。",
                                                    (true, false) => "Minimize to Menu Bar enabled.",
                                                    (false, true) => "已停用最小化至選單列。",
                                                    (false, false) => "Minimize to Menu Bar disabled.",
                                                }
                                            } else {
                                                match (next, zh_hk) {
                                                    (true, true) => "已啟用最小化至系統匣。",
                                                    (true, false) => "Minimize to System Tray enabled.",
                                                    (false, true) => "已停用最小化至系統匣。",
                                                    (false, false) => "Minimize to System Tray disabled.",
                                                }
                                            };
                                            set_banner(&w, false, msg);
                                        }
                                        Err(err) => {
                                            set_banner(
                                                &w,
                                                true,
                                                format!("Failed to save tray setting: {err}"),
                                            );
                                        }
                                    }
                                }
                            });
                        }
                        TrayEvent::ToggleDarkMode => {
                            let next = !gw_tray.config_snapshot().dark_mode;
                            let save_res = gw_tray.update_config(|c| c.dark_mode = next);
                            th_quit.refresh();
                            let w_copy = ui_weak_tray.clone();
                            let rd_c = rd_tray.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = w_copy.upgrade() {
                                    match save_res {
                                        Ok(_) => w.invoke_apply_theme(next),
                                        Err(err) => set_banner(
                                            &w,
                                            true,
                                            format!("Failed to save theme setting: {err}"),
                                        ),
                                    }
                                }
                                rd_c();
                            });
                        }
                        TrayEvent::OpenDataFolder => {
                            let dir = waystone_data_dir();
                            if let Err(err) = open_folder(&dir) {
                                let zh_hk = is_zh_hk(&gw_tray.config_snapshot().language);
                                let w_copy = ui_weak_tray.clone();
                                let msg = err.to_string();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(w) = w_copy.upgrade() {
                                        w.set_banner_is_error(true);
                                        w.set_status_banner(
                                            if zh_hk {
                                                format!("開啟資料夾失敗：{msg}")
                                            } else {
                                                format!("Failed opening folder: {msg}")
                                            }
                                            .into(),
                                        );
                                    }
                                });
                            }
                        }
                        TrayEvent::QuitApp => {
                            th_quit.remove();
                            rt_quit.block_on(gw_tray.shutdown_all());
                            let _ = slint::invoke_from_event_loop(|| {
                                let _ = slint::quit_event_loop();
                            });
                            break;
                        }
                    }
                }
            })
            .ok();
    }

    // Auto-refresh UI and focus window when an OAuth login completes via /oauth/callback
    {
        let ui_weak_oauth = ui.as_weak();
        let gw_oauth = Arc::clone(&gateway);
        let pending_oauth = Arc::clone(&pending_enable_plugin);
        let rp_oauth = refresh_plugins.clone();
        let rd_oauth = refresh_dashboard.clone();
        let rs_oauth = refresh_skills.clone();
        rt_handle.spawn(async move {
            loop {
                match oauth_rx.recv().await {
                    Ok(plugin_id) => {
                        let should_enable = {
                            let mut guard = pending_oauth.lock().unwrap_or_else(|e| e.into_inner());
                            if guard.as_deref() == Some(plugin_id.as_str()) {
                                *guard = None;
                                true
                            } else {
                                false
                            }
                        };
                        let mut enable_err: Option<String> = None;
                        if should_enable {
                            if let Err(err) = gw_oauth.set_plugin_enabled(&plugin_id, true).await {
                                enable_err = Some(err.to_string());
                            } else if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                                let _ = sync_connected_agent_routers(
                                    &gw_oauth.config_snapshot(),
                                    &gw_oauth.enabled_manifests(),
                                );
                            }
                        }
                        let count = gw_oauth
                            .db()
                            .count_tools_for_plugins(std::slice::from_ref(&plugin_id))
                            .unwrap_or(0);
                        let err_msg = enable_err.or_else(|| gw_oauth.last_plugin_error(&plugin_id));
                        let w_copy = ui_weak_oauth.clone();
                        let gw_ui = Arc::clone(&gw_oauth);
                        let rp_c = rp_oauth.clone();
                        let rd_c = rd_oauth.clone();
                        let rs_c = rs_oauth.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            rp_c();
                            rd_c();
                            rs_c();
                            if let Some(w) = w_copy.upgrade() {
                                w.set_show_plugin_auth_prompt(false);
                                if w.get_show_plugin_config()
                                    && w.get_selected_plugin_id().as_str() == plugin_id
                                {
                                    refresh_config_oauth_accounts(&w, &gw_ui, &plugin_id);
                                }
                                if let Some(err) = err_msg {
                                    w.set_banner_is_error(true);
                                    w.set_status_banner(
                                        format!(
                                            "Signed in to {plugin_id}, but activation/tool refresh failed: {err}"
                                        )
                                        .into(),
                                    );
                                } else if should_enable {
                                    w.set_banner_is_error(false);
                                    w.set_status_banner(
                                        format!(
                                            "Signed in and enabled {plugin_id} ({count} tool(s) indexed)"
                                        )
                                        .into(),
                                    );
                                } else {
                                    w.set_banner_is_error(false);
                                    w.set_status_banner(
                                        format!(
                                            "Signed in to {plugin_id} and refreshed {count} tool(s)"
                                        )
                                        .into(),
                                    );
                                }
                            }
                            restore_and_focus_window(&w_copy);
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // Instantly refresh Catalog, My Catalog, Gateway logs, and Skills when an AI agent calls `add_tool` / `remove_tool`
    {
        let mut plugins_rx = gateway.subscribe_plugins_changed();
        let ui_weak_p = ui.as_weak();
        let gw_p = Arc::clone(&gateway);
        let rp_p = refresh_plugins.clone();
        let rd_p = refresh_dashboard.clone();
        let rs_p = refresh_skills.clone();
        rt_handle.spawn(async move {
            while let Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) = plugins_rx.recv().await {
                let w_copy = ui_weak_p.clone();
                let gw_c = Arc::clone(&gw_p);
                let rp_c = rp_p.clone();
                let rd_c = rd_p.clone();
                let rs_c = rs_p.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        if w.get_show_plugin_config() {
                            let sel = w.get_selected_plugin_id();
                            let exists = gw_c
                                .all_manifests()
                                .into_iter()
                                .any(|m| m.id == sel.as_str());
                            if !exists {
                                w.set_show_plugin_config(false);
                            }
                        }
                    }
                    rp_c();
                    rd_c();
                    rs_c();
                });
            }
        });
    }

    // Wire Callbacks
    {
        let rd = refresh_dashboard.clone();
        let ra = refresh_agents.clone();
        let rp = refresh_plugins.clone();
        let rs = refresh_skills.clone();
        ui.on_refresh_all(move || {
            rd();
            ra();
            rp();
            rs();
        });
    }

    {
        let lsf = load_settings_form.clone();
        let rd = refresh_dashboard.clone();
        ui.on_settings_opened(move || {
            lsf();
            rd();
        });
    }

    {
        let pending = Arc::clone(&pending_enable_plugin);
        ui.on_plugin_config_drawer_closed(move || {
            *pending.lock().unwrap_or_else(|e| e.into_inner()) = None;
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_open_agent_config(move |path| {
            let p = PathBuf::from(path.as_str());
            let dir = if p.is_dir() {
                p
            } else {
                p.parent().map(|d| d.to_path_buf()).unwrap_or(p)
            };
            if let Err(err) = open_folder(&dir) {
                if let Some(w) = ui_weak.upgrade() {
                    set_banner(&w, true, format!("Failed opening folder: {err}"));
                }
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_dismiss_onboarding(move || {
            if let Err(err) = gw.update_config(|c| c.onboarding_dismissed = true) {
                if let Some(w) = ui_weak.upgrade() {
                    set_banner(&w, true, format!("Failed to save onboarding state: {err}"));
                }
            }
            rd();
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_copy_text(move |txt| {
            let s = txt.to_string();
            let res = copy_to_clipboard(&s);
            if let Some(w) = ui_weak.upgrade() {
                match res {
                    Ok(()) => set_banner(&w, false, format!("Copied to clipboard: {s}")),
                    Err(err) => set_banner(&w, true, format!("Clipboard copy failed: {err}")),
                }
            }
        });
    }

    {
        let ra = refresh_agents.clone();
        let rd = refresh_dashboard.clone();
        ui.on_rescan_agents(move || {
            // Agent counts shown in the sidebar are refreshed by `rd`; detection of the list is `ra`.
            rd();
            ra();
        });
    }

    {
        let ui_weak = ui.as_weak();
        let ra = refresh_agents.clone();
        ui.on_set_show_undetected_agents(move |v| {
            if let Some(w) = ui_weak.upgrade() {
                w.set_show_undetected_agents(v);
            }
            ra();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        let th = Arc::clone(&tray_handle);
        ui.on_set_dark_mode(move |dark| {
            match gw.update_config(|c| {
                c.dark_mode = dark;
            }) {
                Ok(_) => th.refresh(),
                Err(err) => {
                    if let Some(w) = ui_weak.upgrade() {
                        w.invoke_apply_theme(gw.config_snapshot().dark_mode);
                        set_banner(&w, true, format!("Failed to save dark mode setting: {err}"));
                    }
                }
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        let th = Arc::clone(&tray_handle);
        let rd = refresh_dashboard.clone();
        let rs = refresh_skills.clone();
        ui.on_set_language(move |lang| {
            let zh_hk = is_zh_hk(lang.as_str());
            match gw.update_config(|c| {
                c.language = lang.to_string();
            }) {
                Ok(_) => {
                    th.refresh();
                    if let Some(w) = ui_weak.upgrade() {
                        sync_skill_dropdown_labels(&w, zh_hk);
                    }
                }
                Err(err) => {
                    if let Some(w) = ui_weak.upgrade() {
                        let prev_zh = is_zh_hk(&gw.config_snapshot().language);
                        w.invoke_apply_language(prev_zh);
                        set_banner(&w, true, format!("Failed to save language setting: {err}"));
                    }
                }
            }
            rd();
            rs();
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_open_data_folder(move || {
            let dir = waystone_data_dir();
            if let Err(err) = open_folder(&dir) {
                if let Some(w) = ui_weak.upgrade() {
                    set_banner(&w, true, format!("Failed opening folder: {err}"));
                }
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ra = refresh_agents.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_toggle_agent_connection(move |agent_id, connect| {
            let Some(kind) = parse_agent_kind(&agent_id) else { return };
            let cfg = gw.config_snapshot();
            let pref = cfg.agent_prefs.get(agent_id.as_str()).cloned().unwrap_or_default();
            let exe = std::env::current_exe().unwrap_or_else(|_| {
                PathBuf::from(if cfg!(windows) { "waystone.exe" } else { "waystone" })
            });
            let res = if connect {
                let enabled = gw.enabled_manifests();
                connect_agent(kind, &exe, cfg.effective_port(), pref.transport, &cfg, &enabled)
            } else {
                disconnect_agent(kind)
            };
            if res.is_ok() {
                // Remember the user's choice so it can be restored/healed after a restart.
                let kid = agent_id.to_string();
                if let Err(e) = gw.update_config(|c| {
                    c.agent_prefs.entry(kid).or_default().connected = Some(connect);
                }) {
                    if let Some(w) = ui_weak.upgrade() {
                        set_banner(&w, true, format!("Could not save settings: {e}"));
                    }
                }
            }
            if let Some(w) = ui_weak.upgrade() {
                match res {
                    Ok(()) => {
                        let proto = match pref.transport {
                            AgentTransport::Http => "Streamable HTTP",
                            AgentTransport::Stdio => "Stdio",
                        };
                        w.set_banner_is_error(false);
                        w.set_status_banner(
                            if connect {
                                format!(
                                    "Connected Waystone ({proto}) to {}. Restart {} to load it.",
                                    kind.display_name(),
                                    kind.display_name()
                                )
                            } else {
                                format!("Removed Waystone from {}", kind.display_name())
                            }
                            .into(),
                        );
                    }
                    Err(e) => {
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Agent update failed: {e}").into());
                    }
                }
            }
            ra();
            rd();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ra = refresh_agents.clone();
        let ui_weak = ui.as_weak();
        ui.on_set_agent_transport(move |agent_id, mode| {
            let transport = if mode == "stdio" {
                AgentTransport::Stdio
            } else {
                AgentTransport::Http
            };
            let kind_for_default = parse_agent_kind(&agent_id);
            if let Err(e) = gw.update_config(|cfg| {
                let default_mode = kind_for_default.map(|k| cfg.effective_guidance_mode(k));
                let entry = cfg.agent_prefs.entry(agent_id.to_string()).or_default();
                if entry.guidance_mode.is_none() {
                    entry.guidance_mode = default_mode;
                }
                entry.transport = transport;
            }) {
                if let Some(w) = ui_weak.upgrade() {
                    set_banner(&w, true, format!("Could not save settings: {e}"));
                }
            }
            if let Some(kind) = parse_agent_kind(&agent_id) {
                let cfg = gw.config_snapshot();
                let agents = detect_all_agents(&cfg);
                if agents.iter().any(|a| a.kind == kind && a.connected) {
                    let exe = std::env::current_exe().unwrap_or_else(|_| {
                        PathBuf::from(if cfg!(windows) { "waystone.exe" } else { "waystone" })
                    });
                    let enabled = gw.enabled_manifests();
                    if let Err(e) = connect_agent(kind, &exe, cfg.effective_port(), transport, &cfg, &enabled) {
                        if let Some(w) = ui_weak.upgrade() {
                            w.set_banner_is_error(true);
                            w.set_status_banner(format!("Transport switch failed: {e}").into());
                        }
                    } else if let Some(w) = ui_weak.upgrade() {
                        let proto = match transport {
                            AgentTransport::Http => "Streamable HTTP",
                            AgentTransport::Stdio => "Stdio",
                        };
                        w.set_banner_is_error(false);
                        w.set_status_banner(
                            format!("Switched {} to {proto}", kind.display_name()).into(),
                        );
                    }
                } else if let Some(w) = ui_weak.upgrade() {
                    set_banner(
                        &w,
                        false,
                        format!("Saved. {} will use it when you connect.", kind.display_name()),
                    );
                }
            }
            ra();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ra = refresh_agents.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_set_agent_guidance_mode(move |agent_id, mode_str| {
            let mode = AgentGuidanceMode::from_str_lossy(mode_str.as_str());
            if let Err(e) = gw.update_config(|cfg| {
                let entry = cfg.agent_prefs.entry(agent_id.to_string()).or_default();
                entry.guidance_mode = Some(mode);
                entry.install_router_skill = mode.wants_skill();
            }) {
                if let Some(w) = ui_weak.upgrade() {
                    set_banner(&w, true, format!("Could not save settings: {e}"));
                }
            }
            let cfg = gw.config_snapshot();
            let zh_hk = is_zh_hk(&cfg.language);
            let agent_name = parse_agent_kind(agent_id.as_str())
                .map(|k| k.display_name().to_string())
                .unwrap_or_else(|| agent_id.to_string());
            let sync_res = if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                sync_connected_agent_routers(&cfg, &gw.enabled_manifests())
            } else {
                Ok(0)
            };
            if let Some(w) = ui_weak.upgrade() {
                match sync_res {
                    Ok(_) => {
                        w.set_banner_is_error(false);
                        let label = match (mode, zh_hk) {
                            (AgentGuidanceMode::None, true) => "無 (None)",
                            (AgentGuidanceMode::None, false) => "None",
                            (AgentGuidanceMode::SkillOnly, true) => "技能 (Skill)",
                            (AgentGuidanceMode::SkillOnly, false) => "Skill",
                            (AgentGuidanceMode::SkillAndRule, true) => "技能 + 規則 (Skill + Rule)",
                            (AgentGuidanceMode::SkillAndRule, false) => "Skill + Rule",
                        };
                        let msg = if zh_hk {
                            format!("已將 {agent_name} 的導引模式設為「{label}」")
                        } else {
                            format!("Set {agent_name} guidance mode to {label}")
                        };
                        w.set_status_banner(msg.into());
                    }
                    Err(e) => {
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Guidance sync failed for {agent_name}: {e}").into());
                    }
                }
            }
            ra();
            rd();
        });
    }

    // Plugin callbacks
    {
        let rp = refresh_plugins.clone();
        ui.on_filter_plugins(move |_, _| {
            rp();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let pending_toggle = Arc::clone(&pending_enable_plugin);
        let rp = refresh_plugins.clone();
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_toggle_plugin_enabled(move |pid, enabled| {
            let pid_str = pid.to_string();
            if enabled {
                let auth_req = gw.plugin_auth_requirement(&pid_str);
                match auth_req {
                    PluginAuthRequirement::NeedsGoogleOAuthCredentials
                    | PluginAuthRequirement::NeedsRequiredSecret => {
                        *pending_toggle.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(pid_str.clone());
                        if let Some(w) = ui_weak.upgrade() {
                            w.set_show_plugin_auth_prompt(false);
                            open_plugin_config_drawer(&w, &gw, &pid_str, true);
                            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
                            w.set_banner_is_error(false);
                            let msg = if auth_req == PluginAuthRequirement::NeedsGoogleOAuthCredentials {
                                if zh_hk {
                                    format!("啟用 {pid_str} 前，請先填寫 Google OAuth Client ID 與 Client Secret（或貼上 client_secret_*.json）並使用 Chrome 登入。")
                                } else {
                                    format!("Before enabling {pid_str}, enter your Google OAuth Client ID & Client Secret (or paste client_secret_*.json) and sign in with Chrome.")
                                }
                            } else if zh_hk {
                                format!("啟用 {pid_str} 前需要先設定必需的權杖／金鑰。")
                            } else {
                                format!("{pid_str} requires an access token or credential before enabling.")
                            };
                            w.set_status_banner(msg.into());
                        }
                        rp();
                        return;
                    }
                    PluginAuthRequirement::NeedsOAuthLogin => {
                        *pending_toggle.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(pid_str.clone());
                        let pname = gw
                            .all_manifests()
                            .into_iter()
                            .find(|m| m.id == pid_str)
                            .map(|m| m.name)
                            .unwrap_or_else(|| pid_str.clone());
                        if let Some(w) = ui_weak.upgrade() {
                            w.set_auth_prompt_plugin_id(pid_str.clone().into());
                            w.set_auth_prompt_plugin_name(pname.into());
                            w.set_show_plugin_auth_prompt(true);
                            w.set_banner_is_error(false);
                            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
                            w.set_status_banner(
                                if zh_hk {
                                    format!("{pid_str} 需要完成 OAuth 登入或設定權杖後才可啟用。")
                                } else {
                                    format!("{pid_str} requires OAuth sign-in before enabling.")
                                }
                                .into(),
                            );
                        }
                        rp();
                        return;
                    }
                    PluginAuthRequirement::Ready => {}
                }
            } else {
                let mut guard = pending_toggle.lock().unwrap_or_else(|e| e.into_inner());
                if guard.as_deref() == Some(pid_str.as_str()) {
                    *guard = None;
                }
            }

            if let Some(w) = ui_weak.upgrade() {
                w.set_banner_is_error(false);
                w.set_status_banner(
                    format!(
                        "{} {}...",
                        if enabled { "Adding" } else { "Removing" },
                        plugin_display_name(&gw, &pid_str)
                    )
                    .into(),
                );
            }
            let display_name = plugin_display_name(&gw, &pid_str);
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rs_c = rs.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let res = gw_bg.set_plugin_enabled(&pid_str, enabled).await;
                if res.is_ok() && std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                    let _ = sync_connected_agent_routers(
                        &gw_bg.config_snapshot(),
                        &gw_bg.enabled_manifests(),
                    );
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        if let Err(e) = res {
                            w.set_banner_is_error(true);
                            w.set_status_banner(
                                format!("Could not update {display_name}: {e}").into(),
                            );
                        } else {
                            w.set_banner_is_error(false);
                            w.set_status_banner(
                                if enabled {
                                    format!("{display_name} added to My Plugins")
                                } else {
                                    format!("{display_name} removed from My Plugins (credentials kept)")
                                }
                                .into(),
                            );
                        }
                    }
                    rp_c();
                    rs_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let pending_conf = Arc::clone(&pending_enable_plugin);
        let rp = refresh_plugins.clone();
        let ui_weak = ui.as_weak();
        ui.on_confirm_plugin_auth_add(move |pid| {
            let pid_str = pid.to_string();
            *pending_conf.lock().unwrap_or_else(|e| e.into_inner()) = Some(pid_str.clone());
            if let Some(w) = ui_weak.upgrade() {
                w.set_show_plugin_auth_prompt(false);
                w.set_banner_is_error(false);
                w.set_status_banner(format!("Starting OAuth login for {pid_str}...").into());
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            rt.spawn(async move {
                let res = gw_bg.start_plugin_oauth(&pid_str).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        match res {
                            Ok(_) => {
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Opened Google Chrome for {pid_str} OAuth login. Complete sign-in in Chrome to finish enabling {pid_str}.")
                                        .into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("OAuth launch failed for {pid_str}: {e}").into(),
                                );
                            }
                        }
                    }
                    rp_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let pending_cfg = Arc::clone(&pending_enable_plugin);
        let ui_weak = ui.as_weak();
        ui.on_configure_plugin_auth_add(move |pid| {
            let pid_str = pid.to_string();
            *pending_cfg.lock().unwrap_or_else(|e| e.into_inner()) = Some(pid_str.clone());
            if let Some(w) = ui_weak.upgrade() {
                w.set_show_plugin_auth_prompt(false);
                open_plugin_config_drawer(&w, &gw, &pid_str, true);
            }
        });
    }

    {
        let pending_cancel = Arc::clone(&pending_enable_plugin);
        let ui_weak = ui.as_weak();
        ui.on_cancel_plugin_auth_add(move || {
            *pending_cancel.lock().unwrap_or_else(|e| e.into_inner()) = None;
            if let Some(w) = ui_weak.upgrade() {
                w.set_show_plugin_auth_prompt(false);
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rp = refresh_plugins.clone();
        let rt = rt_handle.clone();
        let ui_weak = ui.as_weak();
        ui.on_toggle_plugin_keep_warm(move |pid, keep_warm| {
            let res = gw.update_config(|cfg| {
                cfg.plugins.entry(pid.to_string()).or_default().keep_warm = keep_warm;
            });
            if let Some(w) = ui_weak.upgrade() {
                match res {
                    Ok(_) => set_banner(
                        &w,
                        false,
                        if keep_warm {
                            format!("{} will stay running in the background", plugin_display_name(&gw, &pid))
                        } else {
                            format!("{} will stop when idle", plugin_display_name(&gw, &pid))
                        },
                    ),
                    Err(e) => set_banner(&w, true, format!("Could not save settings: {e}")),
                }
            }
            if keep_warm {
                let gw_bg = Arc::clone(&gw);
                rt.spawn(async move { gw_bg.warm_keep_warm_plugins().await });
            }
            rp();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_refresh_plugin_tools(move |pid| {
            let pid_str = pid.to_string();
            if let Some(w) = ui_weak.upgrade() {
                w.set_banner_is_error(false);
                w.set_status_banner(format!("Refreshing tools for {pid_str}...").into());
            }
            let gw_bg = Arc::clone(&gw);
            let rt_ui = rt.clone();
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let res = gw_bg.refresh_plugin_tools(&pid_str).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        match res {
                            Ok(count) => {
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Indexed {count} tools from {pid_str}").into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Refresh {pid_str} failed: {e}").into(),
                                );
                            }
                        }
                        if w.get_show_plugin_tools()
                            && w.get_inspected_plugin_id().as_str() == pid_str
                        {
                            populate_inspector_drawer(&w, &gw_bg, &rt_ui, &pid_str);
                        }
                    }
                    rp_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let ui_weak = ui.as_weak();
        ui.on_start_plugin_oauth(move |pid| {
            let pid_str = pid.to_string();
            if gw.plugin_auth_requirement(&pid_str)
                == PluginAuthRequirement::NeedsGoogleOAuthCredentials
            {
                if let Some(w) = ui_weak.upgrade() {
                    let zh_hk = is_zh_hk(&gw.config_snapshot().language);
                    open_plugin_config_drawer(&w, &gw, &pid_str, false);
                    w.set_banner_is_error(false);
                    w.set_status_banner(
                        if zh_hk {
                            "Google Workspace MCP 需要 Google OAuth 2.0 Client ID 與 Client Secret。請於下方貼上憑證（或貼上 client_secret_*.json），然後按「儲存並使用 Chrome 登入」。"
                        } else {
                            "Google Workspace MCP requires a Google OAuth 2.0 Client ID and Client Secret. Paste them (or your client_secret_*.json) below and click 'Save & Sign in with Chrome'."
                        }
                        .into(),
                    );
                }
                return;
            }
            if let Some(w) = ui_weak.upgrade() {
                w.set_banner_is_error(false);
                w.set_status_banner(format!("Starting OAuth login for {pid_str}...").into());
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            rt.spawn(async move {
                let res = gw_bg.start_plugin_oauth(&pid_str).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        match res {
                            Ok(_) => {
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Opened Google Chrome for {pid_str} OAuth login. Complete sign-in in Chrome — Waystone will automatically refresh tools.")
                                        .into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("OAuth launch failed for {pid_str}: {e}").into(),
                                );
                            }
                        }
                    }
                    rp_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_sign_out_plugin_oauth(move |pid| {
            let pid_str = pid.to_string();
            let active = gw
                .active_plugin_oauth_account(&pid_str)
                .unwrap_or_else(|| "default".to_string());
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let res = gw_bg.remove_plugin_oauth_account(&pid_str, &active).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        match res {
                            Ok(_) => {
                                if w.get_show_plugin_config()
                                    && w.get_selected_plugin_id().as_str() == pid_str
                                {
                                    refresh_config_oauth_accounts(&w, &gw_bg, &pid_str);
                                }
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Signed out @{active} from {pid_str}").into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Sign out failed for {pid_str}: {e}").into(),
                                );
                            }
                        }
                    }
                    rp_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_delete_custom_plugin(move |pid| {
            let pid_str = pid.to_string();
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rs_c = rs.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let res = gw_bg.detach_or_remove_plugin(&pid_str, true).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        if w.get_selected_plugin_id().as_str() == pid_str {
                            w.set_show_plugin_config(false);
                        }
                        w.set_show_plugin_tools(false);
                        match res {
                            Ok(_) => {
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Deleted custom plugin {pid_str}").into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Failed deleting {pid_str}: {e}").into(),
                                );
                            }
                        }
                    }
                    rp_c();
                    rs_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let ui_weak = ui.as_weak();
        ui.on_inspect_plugin_tools(move |pid| {
            let Some(w) = ui_weak.upgrade() else { return };
            w.set_show_plugin_config(false);
            w.set_inspector_subtab(0);
            w.set_playground_output("".into());
            w.set_playground_duration("".into());
            populate_inspector_drawer(&w, &gw, &rt, pid.as_str());
            w.set_show_plugin_tools(true);
        });
    }

    // =========================================================================
    // FEATURE 1 & 2: TOOL SAFETY, PLAYGROUND, LIVE LOGS & RESTART HANDLERS
    // =========================================================================
    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_toggle_plugin_read_only(move |pid, ro| {
            let pid_str = pid.to_string();
            let res = gw.set_plugin_read_only(&pid_str, ro);
            if let Some(w) = ui_weak.upgrade() {
                if let Err(e) = res {
                    w.set_banner_is_error(true);
                    w.set_status_banner(format!("Safe Mode toggle failed: {e}").into());
                } else {
                    if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                        let _ = sync_connected_agent_routers(
                            &gw.config_snapshot(),
                            &gw.enabled_manifests(),
                        );
                    }
                    w.set_banner_is_error(false);
                    w.set_status_banner(
                        if ro {
                            format!("Enabled Read-Only Safe Mode on {pid_str}")
                        } else {
                            format!("Disabled Read-Only Safe Mode on {pid_str}")
                        }
                        .into(),
                    );
                    if w.get_show_plugin_tools()
                        && w.get_inspected_plugin_id().as_str() == pid_str
                    {
                        populate_inspector_drawer(&w, &gw, &rt, &pid_str);
                    }
                }
            }
            rp();
            rd();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_toggle_tool_enabled(move |pid, tname, enabled| {
            let pid_str = pid.to_string();
            let res = gw.set_tool_enabled(&pid_str, tname.as_str(), enabled);
            if let Some(w) = ui_weak.upgrade() {
                if let Err(e) = res {
                    w.set_banner_is_error(true);
                    w.set_status_banner(format!("Tool toggle failed: {e}").into());
                } else if w.get_show_plugin_tools()
                    && w.get_inspected_plugin_id().as_str() == pid_str
                {
                    populate_inspector_drawer(&w, &gw, &rt, &pid_str);
                }
            }
            rp();
            rd();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_restart_plugin(move |pid| {
            let pid_str = pid.to_string();
            if let Some(w) = ui_weak.upgrade() {
                w.set_banner_is_error(false);
                w.set_status_banner(format!("Restarting {pid_str}...").into());
            }
            let gw_bg = Arc::clone(&gw);
            let rt_ui = rt.clone();
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let res = gw_bg.restart_plugin(&pid_str).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        match res {
                            Ok(count) => {
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Restarted {pid_str} ({count} tools indexed)")
                                        .into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Restart {pid_str} failed: {e}").into(),
                                );
                            }
                        }
                        if w.get_show_plugin_tools()
                            && w.get_inspected_plugin_id().as_str() == pid_str
                        {
                            populate_inspector_drawer(&w, &gw_bg, &rt_ui, &pid_str);
                        }
                    }
                    rp_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_run_playground_tool(move |pid, tname, args_raw| {
            let pid_str = pid.to_string();
            let tool_str = tname.to_string();
            let trimmed = args_raw.trim();
            let parsed = if trimmed.is_empty() {
                Ok(serde_json::json!({}))
            } else {
                serde_json::from_str::<serde_json::Value>(trimmed)
            };
            let args_val = match parsed {
                Ok(v) => v,
                Err(e) => {
                    if let Some(w) = ui_weak.upgrade() {
                        w.set_playground_is_error(true);
                        w.set_playground_duration("JSON Error".into());
                        w.set_playground_output(format!("Invalid JSON arguments: {e}").into());
                    }
                    return;
                }
            };

            if let Some(w) = ui_weak.upgrade() {
                w.set_playground_busy(true);
                w.set_playground_is_error(false);
                w.set_playground_duration("Running...".into());
                w.set_playground_output("".into());
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let (result, elapsed_ms) = gw_bg.test_tool_call(&pid_str, &tool_str, args_val).await;
                let logs = gw_bg.get_plugin_logs(&pid_str).await;
                let logs_rc: Vec<SharedString> = logs.into_iter().map(Into::into).collect();
                let pretty = serde_json::to_string_pretty(&result)
                    .unwrap_or_else(|_| format!("{result:?}"));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        w.set_playground_busy(false);
                        w.set_playground_is_error(result.is_error);
                        w.set_playground_duration(format!("{elapsed_ms} ms").into());
                        w.set_playground_output(pretty.into());
                        if w.get_inspected_plugin_id().as_str() == pid_str {
                            w.set_inspected_plugin_logs(ModelRc::new(VecModel::from(logs_rc)));
                        }
                    }
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let ui_weak = ui.as_weak();
        ui.on_refresh_plugin_logs(move |pid| {
            let pid_str = pid.to_string();
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            rt.spawn(async move {
                let logs = gw_bg.get_plugin_logs(&pid_str).await;
                let rows: Vec<SharedString> = logs.into_iter().map(Into::into).collect();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        w.set_inspected_plugin_logs(ModelRc::new(VecModel::from(rows)));
                    }
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_clear_plugin_logs(move |pid| {
            gw.clear_plugin_logs(pid.as_str());
            if let Some(w) = ui_weak.upgrade() {
                w.set_inspected_plugin_logs(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
            }
        });
    }

    // =========================================================================
    // FEATURE 4: MULTI-ACCOUNT OAUTH
    // =========================================================================
    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let ui_weak = ui.as_weak();
        ui.on_start_plugin_oauth_account(move |pid, acct| {
            let pid_str = pid.to_string();
            let acct_trimmed = acct.trim().to_string();
            let acct_opt = if acct_trimmed.is_empty() {
                None
            } else {
                Some(acct_trimmed.clone())
            };
            if let Some(w) = ui_weak.upgrade() {
                w.set_banner_is_error(false);
                w.set_status_banner(
                    format!(
                        "Starting OAuth login for {pid_str} (account @{})...",
                        acct_opt.as_deref().unwrap_or("default")
                    )
                    .into(),
                );
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            rt.spawn(async move {
                let res = gw_bg
                    .start_plugin_oauth_for_account(&pid_str, acct_opt.as_deref())
                    .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        match res {
                            Ok(_) => {
                                w.set_selected_plugin_oauth_account_label("".into());
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Opened Google Chrome for {pid_str} account login. Complete sign-in in Chrome.")
                                        .into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("OAuth launch failed for {pid_str}: {e}").into(),
                                );
                            }
                        }
                    }
                    rp_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_switch_plugin_oauth_account(move |pid, acct| {
            let pid_str = pid.to_string();
            let acct_str = acct.to_string();
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let res = gw_bg
                    .set_active_plugin_oauth_account(&pid_str, &acct_str)
                    .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        match res {
                            Ok(()) => {
                                refresh_config_oauth_accounts(&w, &gw_bg, &pid_str);
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Switched {pid_str} active OAuth account to @{acct_str}")
                                        .into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Account switch failed for {pid_str}: {e}").into(),
                                );
                            }
                        }
                    }
                    rp_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_remove_plugin_oauth_account(move |pid, acct| {
            let pid_str = pid.to_string();
            let acct_str = acct.to_string();
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let res = gw_bg
                    .remove_plugin_oauth_account(&pid_str, &acct_str)
                    .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        match res {
                            Ok(_) => {
                                refresh_config_oauth_accounts(&w, &gw_bg, &pid_str);
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Removed OAuth account @{acct_str} from {pid_str}")
                                        .into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Failed removing @{acct_str}: {e}").into(),
                                );
                            }
                        }
                    }
                    rp_c();
                    rd_c();
                });
            });
        });
    }

    // =========================================================================
    // FEATURE 1 & 3: IN-APP UPDATER & INTERACTIVE APPROVAL MODAL
    // =========================================================================
    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_set_auto_check_updates(move |auto_chk| {
            if let Err(err) = gw.update_config(|c| {
                c.auto_check_updates = auto_chk;
            }) {
                if let Some(w) = ui_weak.upgrade() {
                    w.set_setting_auto_check_updates(gw.config_snapshot().auto_check_updates);
                    set_banner(&w, true, format!("Failed to save update setting: {err}"));
                }
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_set_require_mutating_approval(move |req| {
            if let Err(e) = gw.update_config(|c| {
                c.require_mutating_tool_approval = req;
            }) {
                if let Some(w) = ui_weak.upgrade() {
                    w.set_setting_require_mutating_approval(
                        gw.config_snapshot().require_mutating_tool_approval,
                    );
                    set_banner(&w, true, format!("Failed to save setting: {e}"));
                }
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_set_allow_private_remote_mcp(move |allow| {
            if let Err(e) = gw.update_config(|c| {
                c.allow_private_remote_mcp = allow;
            }) {
                if let Some(w) = ui_weak.upgrade() {
                    w.set_setting_allow_private_remote_mcp(
                        gw.config_snapshot().allow_private_remote_mcp,
                    );
                    set_banner(&w, true, format!("Failed to save setting: {e}"));
                }
            }
        });
    }

    {
        let rt = rt_handle.clone();
        let ui_weak = ui.as_weak();
        let upd_arc = Arc::clone(&latest_update);
        ui.on_check_for_updates(move || {
            trigger_update_check(&ui_weak, &rt, &upd_arc, false);
        });
    }

    {
        let rt = rt_handle.clone();
        let ui_weak = ui.as_weak();
        let upd_arc = Arc::clone(&latest_update);
        ui.on_download_and_install_update(move || {
            let info_opt = upd_arc.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let Some(info) = info_opt else {
                if let Some(w) = ui_weak.upgrade() {
                    w.set_banner_is_error(true);
                    w.set_status_banner("Check for updates first before downloading.".into());
                }
                return;
            };
            let display_ver = format_version_tag(&info.tag);
            if let Some(w) = ui_weak.upgrade() {
                w.set_update_downloading(true);
                w.set_update_status_text(
                    format!("Downloading & verifying SHA-256 for {display_ver}...").into(),
                );
            }
            let w_copy = ui_weak.clone();
            rt.spawn(async move {
                let res = download_and_verify_installer(&info).await;
                let launch_res = match &res {
                    Ok(path) => launch_installer(path),
                    Err(_) => Ok(()),
                };
                #[cfg(windows)]
                let launch_succeeded = res.is_ok() && launch_res.is_ok();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        w.set_update_downloading(false);
                        match res {
                            Ok(path) => match launch_res {
                                Ok(()) => {
                                    w.set_banner_is_error(false);
                                    #[cfg(windows)]
                                    let status_msg = format!(
                                        "Verified installer launched ({}). Closing Waystone to finish the update...",
                                        path.display()
                                    );
                                    #[cfg(not(windows))]
                                    let status_msg = format!(
                                        "Verified installer launched ({})",
                                        path.display()
                                    );
                                    w.set_update_status_text(status_msg.into());
                                    #[cfg(windows)]
                                    let banner_msg = format!(
                                        "Verified {display_ver} installer launched. Closing Waystone to complete the update..."
                                    );
                                    #[cfg(not(windows))]
                                    let banner_msg = format!(
                                        "Verified {display_ver} installer launched. Follow installer steps to update."
                                    );
                                    w.set_status_banner(banner_msg.into());
                                }
                                Err(e) => {
                                    w.set_banner_is_error(true);
                                    w.set_status_banner(
                                        format!("Downloaded verified installer, launch failed: {e}")
                                            .into(),
                                    );
                                }
                            },
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_update_status_text(format!("Update failed: {e}").into());
                                w.set_status_banner(format!("Update download failed: {e}").into());
                            }
                        }
                    }
                });
                #[cfg(windows)]
                if launch_succeeded {
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                    let _ = slint::invoke_from_event_loop(|| {
                        let _ = slint::quit_event_loop();
                    });
                }
            });
        });
    }

    // Non-blocking startup update check (skipped in isolated screenshot/test sandboxes)
    if initial_cfg.auto_check_updates && std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
        trigger_update_check(&ui.as_weak(), &rt_handle, &latest_update, true);
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_open_plugin_config(move |pid| {
            let Some(w) = ui_weak.upgrade() else { return };
            open_plugin_config_drawer(&w, &gw, pid.as_str(), false);
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_toggle_desktop_global_input(move |enabled| {
            let Some(w) = ui_weak.upgrade() else { return };
            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
            let res = gw.update_config(|cfg| {
                let entry = cfg.plugins.entry("desktop-pilot".to_string()).or_default();
                entry.env.insert(
                    "WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT".to_string(),
                    if enabled { "1" } else { "0" }.to_string(),
                );
            });
            match res {
                Ok(_) => {
                    w.set_selected_plugin_desktop_global_input(enabled);
                    w.set_banner_is_error(false);
                    w.set_status_banner(
                        if zh_hk {
                            if enabled {
                                "已啟用 Desktop Pilot 全域實體滑鼠與快捷鍵（立即生效）"
                            } else {
                                "已停用 Desktop Pilot 全域實體滑鼠與快捷鍵（立即生效）"
                            }
                        } else if enabled {
                            "Desktop Pilot Global Physical Input & Shortcuts enabled (active immediately)"
                        } else {
                            "Desktop Pilot Global Physical Input & Shortcuts disabled (active immediately)"
                        }
                        .into(),
                    );
                }
                Err(e) => {
                    w.set_selected_plugin_desktop_global_input(!enabled);
                    w.set_banner_is_error(true);
                    w.set_status_banner(
                        if zh_hk {
                            format!("無法儲存 Desktop Pilot 設定：{e}")
                        } else {
                            format!("Failed to save Desktop Pilot setting: {e}")
                        }
                        .into(),
                    );
                }
            }
        });
    }
    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_toggle_desktop_safety_gate(move |enabled| {
            let Some(w) = ui_weak.upgrade() else { return };
            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
            let res = gw.update_config(|cfg| {
                let entry = cfg.plugins.entry("desktop-pilot".to_string()).or_default();
                entry.env.insert(
                    "WAYSTONE_DESKTOP_SAFETY_GATE".to_string(),
                    if enabled { "1" } else { "0" }.to_string(),
                );
            });
            match res {
                Ok(_) => {
                    w.set_selected_plugin_desktop_safety_gate(enabled);
                    w.set_banner_is_error(false);
                    w.set_status_banner(
                        if zh_hk {
                            if enabled {
                                "已啟用 Desktop Pilot 確定性安全閘門（立即生效）"
                            } else {
                                "已停用 Desktop Pilot 確定性安全閘門（立即生效）"
                            }
                        } else if enabled {
                            "Desktop Pilot Deterministic Safety Gate enabled (active immediately)"
                        } else {
                            "Desktop Pilot Deterministic Safety Gate disabled (active immediately)"
                        }
                        .into(),
                    );
                }
                Err(e) => {
                    w.set_selected_plugin_desktop_safety_gate(!enabled);
                    w.set_banner_is_error(true);
                    w.set_status_banner(
                        if zh_hk {
                            format!("無法儲存 Desktop Pilot 設定：{e}")
                        } else {
                            format!("Failed to save Desktop Pilot setting: {e}")
                        }
                        .into(),
                    );
                }
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let pending_cfg = Arc::clone(&pending_enable_plugin);
        let rp = refresh_plugins.clone();
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_save_plugin_config(
            move |pid,
                  secret_key_sel,
                  secret_val,
                  dirs_val,
                  oauth_cid,
                  oauth_csec,
                  google_json,
                  launch_oauth_after_save| {
                let pid_str = pid.to_string();
                let chosen_key = secret_key_sel.trim().to_string();
                let mut cid_trimmed = oauth_cid.trim().to_string();
                let mut csec_trimmed = oauth_csec.trim().to_string();
                let json_trimmed = google_json.trim();
                if pid_str.starts_with("google-") && !json_trimmed.is_empty() {
                    match parse_google_oauth_client_json(json_trimmed) {
                        Ok((parsed_cid, parsed_csec)) => {
                            cid_trimmed = parsed_cid;
                            csec_trimmed = parsed_csec;
                        }
                        Err(e) => {
                            if let Some(w) = ui_weak.upgrade() {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Invalid Google OAuth JSON for {pid_str}: {e}")
                                        .into(),
                                );
                            }
                            return;
                        }
                    }
                }
                let dirs: Vec<String> = dirs_val
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();

                let manifest_opt = gw
                    .all_manifests()
                    .into_iter()
                    .find(|m| m.id == pid_str);
                let is_oauth_plugin = matches!(
                    manifest_opt.as_ref().map(|m| &m.runtime),
                    Some(PluginRuntime::RemoteHttp {
                        auth_mode: AuthMode::OAuth2 { .. },
                        ..
                    })
                );

                if let Err(err) = gw.update_config(|cfg| {
                    let entry = cfg.plugins.entry(pid_str.clone()).or_default();
                    if pid_str == "filesystem" || !dirs.is_empty() {
                        entry.allowed_dirs = dirs;
                    }
                    if is_oauth_plugin {
                        entry.oauth_client_id = if cid_trimmed.is_empty() {
                            None
                        } else {
                            Some(cid_trimmed.clone())
                        };
                        if pid_str.starts_with("google-") && !cid_trimmed.is_empty() {
                            cfg.plugins
                                .entry("google-workspace".into())
                                .or_default()
                                .oauth_client_id = Some(cid_trimmed.clone());
                        }
                    }
                }) {
                    if let Some(w) = ui_weak.upgrade() {
                        set_banner(
                            &w,
                            true,
                            format!("Failed to save configuration for {pid_str}: {err}"),
                        );
                    }
                    rp();
                    rd();
                    return;
                }

                let mut vault_err: Option<anyhow::Error> = None;
                if is_oauth_plugin {
                    if !csec_trimmed.is_empty() {
                        if let Err(err) = gw
                            .vault()
                            .set(format!("oauth_client_secret:{pid_str}"), &csec_trimmed)
                        {
                            vault_err = Some(err);
                        }
                        if vault_err.is_none() && pid_str.starts_with("google-") {
                            if let Err(err) = gw
                                .vault()
                                .set("secret:google-workspace:OAUTH_CLIENT_SECRET", &csec_trimmed)
                            {
                                vault_err = Some(err);
                            }
                        }
                    }
                    if vault_err.is_none() && pid_str.starts_with("google-") && !cid_trimmed.is_empty() {
                        if let Err(err) = gw
                            .vault()
                            .set("secret:google-workspace:OAUTH_CLIENT_ID", &cid_trimmed)
                        {
                            vault_err = Some(err);
                        }
                    }
                }

                let trimmed_sec = secret_val.trim();
                let has_new_fallback_token = !trimmed_sec.is_empty();
                if vault_err.is_none() && has_new_fallback_token {
                    if let Some(manifest) = manifest_opt {
                        match manifest.runtime {
                            PluginRuntime::RemoteHttp {
                                auth_mode: AuthMode::OAuth2 { .. },
                                ..
                            } => {
                                if let Err(err) =
                                    gw.vault().set(format!("pat:{pid_str}"), trimmed_sec)
                                {
                                    vault_err = Some(err);
                                }
                            }
                            PluginRuntime::RemoteHttp {
                                auth_mode: AuthMode::BearerSecret { secret_key, .. }
                                    | AuthMode::HeaderSecret { secret_key, .. },
                                ..
                            } => {
                                if let Err(err) = gw
                                    .vault()
                                    .set(format!("secret:{pid_str}:{secret_key}"), trimmed_sec)
                                {
                                    vault_err = Some(err);
                                }
                            }
                            PluginRuntime::Stdio { env_keys, .. } => {
                                let target_key = if !chosen_key.is_empty()
                                    && env_keys.iter().any(|k| k == &chosen_key)
                                {
                                    Some(chosen_key)
                                } else {
                                    env_keys.first().cloned()
                                };
                                if let Some(k) = target_key {
                                    if let Err(err) = gw
                                        .vault()
                                        .set(format!("secret:{pid_str}:{k}"), trimmed_sec)
                                    {
                                        vault_err = Some(err);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }

                if let Some(err) = vault_err {
                    if let Some(w) = ui_weak.upgrade() {
                        set_banner(
                            &w,
                            true,
                            format!("Failed saving secret to encrypted vault for {pid_str}: {err}"),
                        );
                    }
                    rp();
                    rd();
                    return;
                }

                if launch_oauth_after_save && is_oauth_plugin {
                    if gw.plugin_auth_requirement(&pid_str)
                        == PluginAuthRequirement::NeedsGoogleOAuthCredentials
                    {
                        if let Some(w) = ui_weak.upgrade() {
                            w.set_banner_is_error(true);
                            w.set_status_banner(
                                "Google Workspace MCP requires both a Google OAuth 2.0 Client ID and Client Secret."
                                    .into(),
                            );
                        }
                        rp();
                        rd();
                        return;
                    }
                    if let Some(w) = ui_weak.upgrade() {
                        w.set_show_plugin_config(false);
                        w.set_selected_plugin_google_json_input("".into());
                        w.set_banner_is_error(false);
                        w.set_status_banner(
                            format!("Starting OAuth login for {pid_str}...").into(),
                        );
                    }
                    let gw_bg = Arc::clone(&gw);
                    let w_copy = ui_weak.clone();
                    let rp_c = rp.clone();
                    rt.spawn(async move {
                        let res = gw_bg.start_plugin_oauth(&pid_str).await;
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_copy.upgrade() {
                                match res {
                                    Ok(_) => {
                                        w.set_banner_is_error(false);
                                        w.set_status_banner(
                                            format!(
                                                "Opened Google Chrome for {pid_str} OAuth login. Complete sign-in in Chrome to connect."
                                            )
                                            .into(),
                                        );
                                    }
                                    Err(e) => {
                                        w.set_banner_is_error(true);
                                        w.set_status_banner(
                                            format!("OAuth launch failed for {pid_str}: {e}")
                                                .into(),
                                        );
                                    }
                                }
                            }
                            rp_c();
                        });
                    });
                    return;
                }

                let pending_for_this = {
                    let guard = pending_cfg.lock().unwrap_or_else(|e| e.into_inner());
                    guard.as_deref() == Some(pid_str.as_str())
                };
                if pending_for_this
                    && gw.plugin_auth_requirement(&pid_str) == PluginAuthRequirement::Ready
                {
                    {
                        let mut guard = pending_cfg.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.as_deref() == Some(pid_str.as_str()) {
                            *guard = None;
                        }
                    }
                    if let Some(w) = ui_weak.upgrade() {
                        w.set_show_plugin_config(false);
                        w.set_selected_plugin_auth_required_to_add(false);
                        w.set_selected_plugin_google_json_input("".into());
                        w.set_banner_is_error(false);
                        w.set_status_banner(
                            format!("Credentials saved — enabling {pid_str}...").into(),
                        );
                    }
                    let gw_bg = Arc::clone(&gw);
                    let w_copy = ui_weak.clone();
                    let rp_c = rp.clone();
                    let rs_c = rs.clone();
                    let rd_c = rd.clone();
                    rt.spawn(async move {
                        let res = gw_bg.set_plugin_enabled(&pid_str, true).await;
                        if res.is_ok() && std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                            let _ = sync_connected_agent_routers(
                                &gw_bg.config_snapshot(),
                                &gw_bg.enabled_manifests(),
                            );
                        }
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_copy.upgrade() {
                                match res {
                                    Ok(()) => {
                                        w.set_banner_is_error(false);
                                        w.set_status_banner(
                                            format!("Authenticated & enabled {pid_str}").into(),
                                        );
                                    }
                                    Err(e) => {
                                        w.set_banner_is_error(true);
                                        w.set_status_banner(
                                            format!(
                                                "Saved credentials for {pid_str}, enable failed: {e}"
                                            )
                                            .into(),
                                        );
                                    }
                                }
                            }
                            rp_c();
                            rs_c();
                            rd_c();
                        });
                    });
                    return;
                }

                let already_authed_oauth = gw.vault().get_oauth_token(&pid_str).is_some()
                    || gw.vault().get(&format!("pat:{pid_str}")).is_some();
                if is_oauth_plugin && !has_new_fallback_token && !already_authed_oauth {
                    if let Some(w) = ui_weak.upgrade() {
                        w.set_show_plugin_config(false);
                        w.set_selected_plugin_google_json_input("".into());
                        w.set_banner_is_error(false);
                        let shared_note = if pid_str.starts_with("google-") {
                            " (shared across all 9 Google Workspace plugins)"
                        } else {
                            ""
                        };
                        w.set_status_banner(
                            format!(
                                "Saved OAuth credentials for {pid_str}{shared_note}. Click 'Sign in with Chrome' to connect."
                            )
                            .into(),
                        );
                    }
                    rp();
                    rd();
                    return;
                }

                if let Some(w) = ui_weak.upgrade() {
                    w.set_show_plugin_config(false);
                    w.set_selected_plugin_google_json_input("".into());
                    w.set_banner_is_error(false);
                    w.set_status_banner(
                        format!("Saved configuration for {pid_str} — refreshing tools...").into(),
                    );
                }
                let gw_bg = Arc::clone(&gw);
                let w_copy = ui_weak.clone();
                let rp_c = rp.clone();
                let rd_c = rd.clone();
                rt.spawn(async move {
                    let res = gw_bg.refresh_plugin_tools(&pid_str).await;
                    if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                        let _ = sync_connected_agent_routers(
                            &gw_bg.config_snapshot(),
                            &gw_bg.enabled_manifests(),
                        );
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = w_copy.upgrade() {
                            match res {
                                Ok(cnt) => {
                                    w.set_banner_is_error(false);
                                    w.set_status_banner(
                                        format!(
                                            "Saved configuration for {pid_str} ({cnt} tools indexed)"
                                        )
                                        .into(),
                                    );
                                }
                                Err(e) => {
                                    w.set_banner_is_error(true);
                                    w.set_status_banner(
                                        format!(
                                            "Saved configuration for {pid_str}, refresh warning: {e}"
                                        )
                                        .into(),
                                    );
                                }
                            }
                        }
                        rp_c();
                        rd_c();
                    });
                });
            },
        );
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_add_custom_plugin(move |id, name, mode, cmd, args_str, url, oauth| {
            let pid = id.trim().to_string();
            let pname = if name.trim().is_empty() {
                pid.clone()
            } else {
                name.trim().to_string()
            };
            if pid.is_empty() {
                if let Some(w) = ui_weak.upgrade() {
                    w.set_banner_is_error(true);
                    w.set_status_banner("Custom plugin ID cannot be empty".into());
                }
                return;
            }

            let runtime = if mode == "Remote HTTP" {
                let trimmed_url = url.trim().to_string();
                let valid_http = reqwest::Url::parse(&trimmed_url)
                    .ok()
                    .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
                if !valid_http {
                    if let Some(w) = ui_weak.upgrade() {
                        set_banner(
                            &w,
                            true,
                            "Custom Remote HTTP plugin requires a valid http:// or https:// URL",
                        );
                    }
                    return;
                }
                PluginRuntime::RemoteHttp {
                    url: trimmed_url,
                    auth_mode: if oauth {
                        AuthMode::OAuth2 {
                            scopes: vec![],
                            client_id: None,
                            authorization_endpoint: None,
                            token_endpoint: None,
                        }
                    } else {
                        AuthMode::None
                    },
                }
            } else {
                let trimmed_cmd = cmd.trim().to_string();
                if trimmed_cmd.is_empty() {
                    if let Some(w) = ui_weak.upgrade() {
                        set_banner(&w, true, "Custom Stdio plugin command cannot be empty");
                    }
                    return;
                }
                let args = match helpers::split_command_args(args_str.as_str()) {
                    Ok(a) => a,
                    Err(msg) => {
                        if let Some(w) = ui_weak.upgrade() {
                            set_banner(&w, true, format!("Invalid arguments: {msg}"));
                        }
                        return;
                    }
                };
                PluginRuntime::Stdio {
                    command: trimmed_cmd,
                    args,
                    env_keys: vec![],
                }
            };

            let source_url = match &runtime {
                PluginRuntime::RemoteHttp { url, .. } => Some(url.clone()),
                _ => None,
            };
            let manifest = PluginManifest {
                id: pid.clone(),
                name: pname,
                description: "User-added custom MCP plugin".into(),
                category: "Custom".into(),
                runtime,
                default_enabled: true,
                custom: true,
                bundled_skill_names: vec![],
                setup_instructions: None,
                setup_url: None,
                source_url,
                secret_required: false,
            };

            if let Some(w) = ui_weak.upgrade() {
                w.set_banner_is_error(false);
                w.set_status_banner(format!("Adding custom plugin {pid}...").into());
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let res = gw_bg
                    .add_custom_plugin_with_policy(manifest, true, vec![], true)
                    .await;
                let _ = slint::invoke_from_event_loop(move || {
                    match res {
                        Ok(_) => {
                            if let Some(w) = w_copy.upgrade() {
                                w.set_show_add_custom_plugin(false);
                                w.set_banner_is_error(false);
                                w.set_status_banner(format!("Added custom plugin {pid}").into());
                            }
                        }
                        Err(e) => {
                            if let Some(w) = w_copy.upgrade() {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Cannot add custom plugin {pid}: {e}").into(),
                                );
                            }
                        }
                    }
                    rp_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rp = refresh_plugins.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_add_custom_plugin_json(move |raw_json, fallback_id, fallback_name| {
            let raw_str = raw_json.to_string();
            let fb_id = fallback_id.trim().to_string();
            let fb_name = fallback_name.trim().to_string();
            if let Some(w) = ui_weak.upgrade() {
                w.set_banner_is_error(false);
                w.set_status_banner("Importing custom MCP JSON...".into());
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rp_c = rp.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let opt_id = if fb_id.is_empty() { None } else { Some(fb_id.as_str()) };
                let opt_name = if fb_name.is_empty() { None } else { Some(fb_name.as_str()) };
                let res = gw_bg
                    .add_custom_plugins_from_json_with_policy(&raw_str, opt_id, opt_name, true, true)
                    .await;
                let _ = slint::invoke_from_event_loop(move || {
                    match res {
                        Ok(val) => {
                            let ids: Vec<String> = val
                                .get("added")
                                .and_then(|v| v.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|x| {
                                            x.get("plugin_id")
                                                .and_then(|p| p.as_str())
                                                .map(ToString::to_string)
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            let skipped = val
                                .get("skipped_errors")
                                .and_then(|v| v.as_array())
                                .map(|a| a.len())
                                .unwrap_or(0);
                            if let Some(w) = w_copy.upgrade() {
                                w.set_custom_plugin_json("".into());
                                w.set_custom_plugin_id("".into());
                                w.set_custom_plugin_name("".into());
                                w.set_show_add_custom_plugin(false);
                                w.set_banner_is_error(false);
                                let mut msg = format!("Imported custom MCP(s): {}", ids.join(", "));
                                if skipped > 0 {
                                    msg.push_str(&format!(" ({skipped} skipped)"));
                                }
                                w.set_status_banner(msg.into());
                            }
                        }
                        Err(e) => {
                            if let Some(w) = w_copy.upgrade() {
                                w.set_banner_is_error(true);
                                w.set_status_banner(format!("JSON import failed: {e}").into());
                            }
                        }
                    }
                    rp_c();
                    rd_c();
                });
            });
        });
    }

    // Skill Catalog callbacks
    {
        let rs = refresh_skills.clone();
        ui.on_search_skills_changed(rs);
    }

    {
        let gw = Arc::clone(&gateway);
        let tags_state = Arc::clone(&selected_tags);
        let rs = refresh_skills.clone();
        let ui_weak = ui.as_weak();
        ui.on_clear_skill_filters(move || {
            {
                tags_state.lock().unwrap_or_else(|e| e.into_inner()).clear();
            }
            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
            if let Some(w) = ui_weak.upgrade() {
                w.set_skill_search("".into());
                w.set_skill_selected_category(
                    if zh_hk { "所有分類" } else { "All Categories" }.into(),
                );
                w.set_skill_selected_owner(if zh_hk { "所有作者" } else { "All Owners" }.into());
            }
            rs();
        });
    }

    {
        let tags_state = Arc::clone(&selected_tags);
        let rs = refresh_skills.clone();
        ui.on_toggle_skill_tag(move |tag| {
            {
                let mut set = tags_state.lock().unwrap_or_else(|e| e.into_inner());
                let t = tag.to_string();
                if !set.remove(&t) {
                    set.insert(t);
                }
            }
            rs();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_select_skill(move |qname| {
            let Some(w) = ui_weak.upgrade() else { return };
            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
            if let Ok(Some(detail)) = gw.skills().get_skill(&qname, true, false) {
                apply_selected_skill_detail(&w, &detail, zh_hk);
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_toggle_skill_active(move |qname, active| {
            let q = qname.to_string();
            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
            match gw.db().set_skill_available(&q, active) {
                Ok(_) => {
                    if let Err(e) = gw.update_config(|c| {
                        c.skill_overrides.insert(q.clone(), active);
                    }) {
                        if let Some(w) = ui_weak.upgrade() {
                            set_banner(&w, true, format!("Could not save skill choice: {e}"));
                        }
                    }
                    let mut projected_count = 0usize;
                    if active {
                        if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                            projected_count = project_skill_to_all_targets(gw.db(), gw.skills(), &q)
                                .unwrap_or(0);
                        }
                    } else {
                        let _ = unproject_all_for_skill(gw.db(), &q);
                    }
                    let _ = gw.db().bump_catalog_revision(None);
                    if let Some(w) = ui_weak.upgrade() {
                        if let Ok(Some(detail)) = gw.skills().get_skill(&q, true, false) {
                            apply_selected_skill_detail(&w, &detail, zh_hk);
                        }
                        w.set_banner_is_error(false);
                        let msg = if zh_hk {
                            if active {
                                format!("已啟用技能 {q}並自動投影至所有 AI 代理（{projected_count} 個位置）")
                            } else {
                                format!("已停用技能 {q}，並已從所有 AI 代理移除")
                            }
                        } else if active {
                            format!("Enabled skill {q} and projected to all AI agents ({projected_count} target(s))")
                        } else {
                            format!("Disabled skill {q} and removed from all AI agents")
                        };
                        w.set_status_banner(msg.into());
                    }
                    rs();
                    rd();
                }
                Err(e) => {
                    if let Some(w) = ui_weak.upgrade() {
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Failed toggling {q}: {e}").into());
                    }
                }
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let tags_state = Arc::clone(&selected_tags);
        let ui_weak = ui.as_weak();
        ui.on_set_all_skills_active(move |active| {
            let Some(w) = ui_weak.upgrade() else { return };
            let zh_hk = is_zh_hk(&gw.config_snapshot().language);
            let (filter, _) = {
                let guard = tags_state.lock().unwrap_or_else(|e| e.into_inner());
                current_skill_filter(&w, &guard)
            };

            let mut targets: Vec<String> = Vec::new();
            let mut page = 1usize;
            loop {
                let query = SkillListQuery {
                    filter: filter.clone(),
                    sort: SortBy::Name,
                    order: None,
                    page,
                    page_size: 100,
                };
                match gw.skills().list_skills(&query) {
                    Ok(list) => {
                        targets.extend(
                            list.items
                                .into_iter()
                                .filter(|s| s.available != active)
                                .map(|s| s.qualified_name),
                        );
                        if !list.has_more {
                            break;
                        }
                        page += 1;
                    }
                    Err(e) => {
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Failed listing skills: {e}").into());
                        return;
                    }
                }
            }

            let mut changed: Vec<String> = Vec::new();
            let mut failures = 0usize;
            let mut first_err = String::new();
            for q in &targets {
                match gw.db().set_skill_available(q, active) {
                    Ok(_) => changed.push(q.clone()),
                    Err(e) => {
                        failures += 1;
                        if first_err.is_empty() {
                            first_err = e.to_string();
                        }
                    }
                }
            }

            let mut projected_count = 0usize;
            if !changed.is_empty() {
                if let Err(e) = gw.update_config(|c| {
                    for q in &changed {
                        c.skill_overrides.insert(q.clone(), active);
                    }
                }) {
                    w.set_banner_is_error(true);
                    w.set_status_banner(format!("Could not save skill choices: {e}").into());
                }
                for q in &changed {
                    if active {
                        if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                            projected_count +=
                                project_skill_to_all_targets(gw.db(), gw.skills(), q).unwrap_or(0);
                        }
                    } else {
                        let _ = unproject_all_for_skill(gw.db(), q);
                    }
                }
                let _ = gw.db().bump_catalog_revision(None);
            }

            let n = changed.len();
            let mut msg = if n == 0 {
                match (zh_hk, active) {
                    (true, true) => "所有符合條件的技能已經啟用".to_string(),
                    (true, false) => "所有符合條件的技能已經停用".to_string(),
                    (false, true) => "All matching skills are already enabled".to_string(),
                    (false, false) => "All matching skills are already disabled".to_string(),
                }
            } else if zh_hk {
                if active {
                    format!("已啟用 {n} 項技能並自動投影至所有 AI 代理（{projected_count} 個位置）")
                } else {
                    format!("已停用 {n} 項技能，並已從所有 AI 代理移除")
                }
            } else if active {
                format!("Enabled {n} skill(s) and projected to all AI agents ({projected_count} target(s))")
            } else {
                format!("Disabled {n} skill(s) and removed from all AI agents")
            };
            if failures > 0 {
                msg.push_str(&format!(" ({failures} failed: {first_err})"));
            }
            w.set_banner_is_error(failures > 0);
            w.set_status_banner(msg.into());
            rs();
            rd();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_add_skill_link(move |url_str| {
            let url = url_str.trim().to_string();
            if url.is_empty() {
                return;
            }
            if let Some(w) = ui_weak.upgrade() {
                w.set_skill_sync_busy(true);
                w.set_skill_sync_current(0);
                w.set_skill_sync_total(1);
                w.set_skill_sync_status(format!("Fetching {url}...").into());
                w.set_banner_is_error(false);
                w.set_status_banner(format!("Syncing skill link `{url}`...").into());
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rs_c = rs.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let gh_tok = gw_bg.github_token();
                let w_prog = w_copy.clone();
                let res = add_or_sync_skill_link_with_progress(
                    gw_bg.db(),
                    &url,
                    gh_tok.as_deref(),
                    move |prog| {
                        let w_p = w_prog.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_p.upgrade() {
                                w.set_skill_sync_current(prog.current as i32);
                                w.set_skill_sync_total(prog.total.max(1) as i32);
                                w.set_skill_sync_status(prog.label.into());
                            }
                        });
                    },
                )
                .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        w.set_skill_sync_busy(false);
                        match res {
                            Ok(report) => {
                                let _ = gw_bg.db().apply_skill_overrides_for_enabled_plugins(
                                    &gw_bg.config_snapshot().skill_overrides,
                                    &gw_bg.enabled_plugin_ids(),
                                );
                                if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                                    let _ = sync_all_active_skill_projections(gw_bg.db(), gw_bg.skills());
                                }
                                let _ = gw_bg.update_config(|c| {
                                    if !c
                                        .linked_skill_urls
                                        .iter()
                                        .any(|u| u.eq_ignore_ascii_case(&url))
                                    {
                                        c.linked_skill_urls.push(url.clone());
                                    }
                                });
                                w.set_add_skill_link_input("".into());
                                w.set_skill_sync_status("".into());
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("Linked & synced {} skill(s) from {}", report.count, url)
                                        .into(),
                                );
                            }
                            Err(e) => {
                                w.set_skill_sync_status("".into());
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Failed linking skill URL: {e}").into(),
                                );
                            }
                        }
                    }
                    rs_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_update_skill(move |qname| {
            let qname_str = qname.to_string();
            if let Some(w) = ui_weak.upgrade() {
                w.set_skill_sync_busy(true);
                w.set_skill_sync_current(0);
                w.set_skill_sync_total(1);
                w.set_skill_sync_status(format!("Checking {qname_str}...").into());
                w.set_banner_is_error(false);
                w.set_status_banner(format!("Updating skill {qname_str}...").into());
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rs_c = rs.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let gh_tok = gw_bg.github_token();
                let res =
                    update_single_skill_with_token(gw_bg.db(), &qname_str, gh_tok.as_deref()).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        w.set_skill_sync_busy(false);
                        w.set_skill_sync_current(1);
                        w.set_skill_sync_total(1);
                        w.set_skill_sync_status("".into());
                        match res {
                            Ok(u) => {
                                let _ = gw_bg.db().apply_skill_overrides_for_enabled_plugins(
                                    &gw_bg.config_snapshot().skill_overrides,
                                    &gw_bg.enabled_plugin_ids(),
                                );
                                if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                                    let _ = sync_all_active_skill_projections(gw_bg.db(), gw_bg.skills());
                                }
                                w.set_banner_is_error(false);
                                w.set_status_banner(
                                    format!("{}: {}", u.qualified_name, u.message).into(),
                                );
                                if let Ok(Some(detail)) =
                                    gw_bg.skills().get_skill(&qname_str, true, false)
                                {
                                    let zh_hk = is_zh_hk(&gw_bg.config_snapshot().language);
                                    apply_selected_skill_detail(&w, &detail, zh_hk);
                                }
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Update {qname_str} failed: {e}").into(),
                                );
                            }
                        }
                    }
                    rs_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rt = rt_handle.clone();
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_update_all_skills(move || {
            let links = gw.config_snapshot().linked_skill_urls;
            if let Some(w) = ui_weak.upgrade() {
                w.set_skill_sync_busy(true);
                w.set_skill_sync_current(0);
                w.set_skill_sync_total(1);
                w.set_skill_sync_status("Starting skill update check...".into());
                w.set_banner_is_error(false);
                w.set_status_banner(
                    format!("Checking {} linked skill source(s)...", links.len()).into(),
                );
            }
            let gw_bg = Arc::clone(&gw);
            let w_copy = ui_weak.clone();
            let rs_c = rs.clone();
            let rd_c = rd.clone();
            rt.spawn(async move {
                let gh_tok = gw_bg.github_token();
                let w_prog = w_copy.clone();
                let res = update_all_linked_skills_with_progress(
                    gw_bg.db(),
                    &links,
                    gh_tok.as_deref(),
                    move |prog| {
                        let w_p = w_prog.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_p.upgrade() {
                                w.set_skill_sync_current(prog.current as i32);
                                w.set_skill_sync_total(prog.total.max(1) as i32);
                                w.set_skill_sync_status(
                                    format!(
                                        "{}/{} — {} ({} updated, {} unchanged, {} failed)",
                                        prog.current,
                                        prog.total,
                                        prog.label,
                                        prog.updated,
                                        prog.unchanged,
                                        prog.failed
                                    )
                                    .into(),
                                );
                            }
                        });
                    },
                )
                .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_copy.upgrade() {
                        w.set_skill_sync_busy(false);
                        w.set_skill_sync_status("".into());
                        match res {
                            Ok(rep) => {
                                let _ = gw_bg.db().apply_skill_overrides_for_enabled_plugins(
                                    &gw_bg.config_snapshot().skill_overrides,
                                    &gw_bg.enabled_plugin_ids(),
                                );
                                if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                                    let _ = sync_all_active_skill_projections(gw_bg.db(), gw_bg.skills());
                                }
                                w.set_banner_is_error(rep.failed > 0 && rep.updated == 0);
                                w.set_status_banner(
                                    format!(
                                        "Skill update finished: {} updated, {} unchanged, {} failed",
                                        rep.updated, rep.unchanged, rep.failed
                                    )
                                    .into(),
                                );
                            }
                            Err(e) => {
                                w.set_banner_is_error(true);
                                w.set_status_banner(
                                    format!("Bulk skill update failed: {e}").into(),
                                );
                            }
                        }
                    }
                    rs_c();
                    rd_c();
                });
            });
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_delete_skill(move |qname| {
            let q = qname.trim().to_string();
            if q.is_empty() {
                return;
            }
            let detail = match gw.skills().get_skill(&q, false, false) {
                Ok(Some(d)) => d,
                Ok(None) => return,
                Err(e) => {
                    if let Some(w) = ui_weak.upgrade() {
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Failed deleting {q}: {e}").into());
                    }
                    return;
                }
            };
            if !(detail.source.starts_with("link") || detail.source.starts_with("import:")) {
                if let Some(w) = ui_weak.upgrade() {
                    w.set_banner_is_error(true);
                    w.set_status_banner(
                        format!(
                            "Bundled or watched skill `{}` cannot be deleted directly.",
                            detail.qualified_name
                        )
                        .into(),
                    );
                }
                return;
            }
            if let Some(ref sp) = detail.skill_path {
                let linked_root = waystone_data_dir().join("linked-skills");
                if let (Ok(canon_root), Some(parent)) = (
                    std::fs::canonicalize(&linked_root),
                    std::path::Path::new(sp).parent(),
                ) {
                    if let Ok(canon_parent) = std::fs::canonicalize(parent) {
                        if canon_parent.starts_with(&canon_root) && canon_parent != canon_root {
                            let _ = std::fs::remove_dir_all(canon_parent);
                        }
                    }
                }
            }
            let _ = unproject_all_for_skill(gw.db(), &detail.qualified_name);
            match gw.db().delete_skill(&detail.qualified_name) {
                Ok(_) => {
                    let _ = gw.db().bump_catalog_revision(None);
                    let remove_url = detail.source_url.as_ref().and_then(|src_url| {
                        let still_used = gw
                            .db()
                            .list_linked_skills()
                            .map(|items| {
                                items
                                    .iter()
                                    .any(|item| item.source_url.eq_ignore_ascii_case(src_url))
                            })
                            .unwrap_or(false);
                        if still_used {
                            None
                        } else {
                            Some(src_url.clone())
                        }
                    });
                    let _ = gw.update_config(|c| {
                        c.skill_overrides.remove(&detail.qualified_name);
                        if let Some(ref src_url) = remove_url {
                            c.linked_skill_urls
                                .retain(|u| !u.eq_ignore_ascii_case(src_url));
                        }
                    });
                    if let Some(w) = ui_weak.upgrade() {
                        clear_selected_skill_detail(&w);
                        w.set_banner_is_error(false);
                        w.set_status_banner(
                            format!("Deleted skill `{}`.", detail.qualified_name).into(),
                        );
                    }
                }
                Err(e) => {
                    if let Some(w) = ui_weak.upgrade() {
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Failed deleting {q}: {e}").into());
                    }
                }
            }
            rs();
            rd();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_open_skill_link(move |url| {
            let cfg = gw.config_snapshot();
            if let Err(e) = launch_in_chrome(&url, cfg.chrome_path.as_deref()) {
                if let Some(w) = ui_weak.upgrade() {
                    w.set_banner_is_error(true);
                    w.set_status_banner(format!("Failed opening link: {e}").into());
                }
            }
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let watcher_add = skill_watcher.clone();
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_add_skill_folder(move |dir_str| {
            let trimmed = dir_str.trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            let cfg = match gw.update_config(|c| {
                if !c.watched_skill_dirs.iter().any(|d| d.eq_ignore_ascii_case(&trimmed)) {
                    c.watched_skill_dirs.push(trimmed.clone());
                }
            }) {
                Ok(c) => c,
                Err(err) => {
                    if let Some(w) = ui_weak.upgrade() {
                        set_banner(&w, true, format!("Failed saving watched folder: {err}"));
                    }
                    return;
                }
            };
            if let Some(ref watcher) = watcher_add {
                watcher.watch_dir(&trimmed);
            }
            let sync_res = sync_skill_directories(gw.db(), &cfg.watched_skill_dirs);
            let _ = gw.db().apply_skill_overrides_for_enabled_plugins(
                &cfg.skill_overrides,
                &gw.enabled_plugin_ids(),
            );
            if let Some(w) = ui_weak.upgrade() {
                w.set_add_skill_folder_input("".into());
                match sync_res {
                    Ok(count) => set_banner(
                        &w,
                        false,
                        format!("Watching `{trimmed}` ({count} folder skill(s) indexed)."),
                    ),
                    Err(err) => set_banner(
                        &w,
                        true,
                        format!("Saved folder `{trimmed}`, but indexing failed: {err}"),
                    ),
                }
            }
            rs();
            rd();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let watcher_rem = skill_watcher.clone();
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_remove_skill_folder(move |dir_str| {
            let trimmed = dir_str.trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            if let Err(err) = gw.update_config(|c| {
                c.watched_skill_dirs
                    .retain(|d| !d.eq_ignore_ascii_case(&trimmed));
            }) {
                if let Some(w) = ui_weak.upgrade() {
                    set_banner(&w, true, format!("Failed removing watched folder: {err}"));
                }
                return;
            }
            if let Some(ref watcher) = watcher_rem {
                watcher.unwatch_dir(&trimmed);
            }
            let rem_res = remove_watched_directory(gw.db(), &trimmed);
            if let Some(w) = ui_weak.upgrade() {
                match rem_res {
                    Ok(_) => set_banner(&w, false, format!("Stopped watching `{trimmed}`.")),
                    Err(err) => set_banner(
                        &w,
                        true,
                        format!("Removed `{trimmed}` from config, but cleanup failed: {err}"),
                    ),
                }
            }
            rs();
            rd();
        });
    }

    {
        let gw = Arc::clone(&gateway);
        let rs = refresh_skills.clone();
        let rd = refresh_dashboard.clone();
        let ui_weak = ui.as_weak();
        ui.on_import_skill_catalog(move |path_str| {
            let p = PathBuf::from(path_str.trim());
            let res = import_json_catalog(gw.db(), &p);
            if let Some(w) = ui_weak.upgrade() {
                match res {
                    Ok(n) => {
                        w.set_banner_is_error(false);
                        w.set_status_banner(format!("Imported {n} skills from {}", p.display()).into());
                    }
                    Err(e) => {
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Catalog import failed: {e}").into());
                    }
                }
            }
            rs();
            rd();
        });
    }

    // Settings callbacks
    {
        let gw = Arc::clone(&gateway);
        let rd = refresh_dashboard.clone();
        let lsf = load_settings_form.clone();
        let th = Arc::clone(&tray_handle);
        let ui_weak = ui.as_weak();
        ui.on_save_settings(
            move |port_str, idle_str, min_tray, launch_startup, chrome_str, data_dir_str| {
                const MAX_IDLE_TIMEOUT_SECS: u64 = 86_400 * 7;
                let zh_hk = is_zh_hk(&gw.config_snapshot().language);
                let port = match port_str.trim().parse::<u16>() {
                    Ok(p) if p >= 1024 => p,
                    _ => {
                        if let Some(w) = ui_weak.upgrade() {
                            set_banner(
                                &w,
                                true,
                                if zh_hk {
                                    "埠號無效：請輸入 1024–65535 之間的數字。設定未儲存。"
                                } else {
                                    "Invalid port: enter a number between 1024 and 65535. Nothing was saved."
                                },
                            );
                        }
                        return;
                    }
                };
                let idle = match idle_str.trim().parse::<u64>() {
                    Ok(v) if (30..=MAX_IDLE_TIMEOUT_SECS).contains(&v) => v,
                    _ => {
                        if let Some(w) = ui_weak.upgrade() {
                            set_banner(
                                &w,
                                true,
                                if zh_hk {
                                    "閒置逾時無效：請輸入 30–604800 秒（最多 7 天）。設定未儲存。"
                                } else {
                                    "Invalid idle timeout: enter between 30 and 604800 seconds (7 days max). Nothing was saved."
                                },
                            );
                        }
                        return;
                    }
                };
                let running_port = gw.config_snapshot().effective_port();
                let chrome = chrome_str.trim().to_string();
                let new_data_dir = data_dir_str.trim().to_string();
                let mut autostart_err: Option<String> = None;
                let mut data_dir_err: Option<String> = None;
                let mut data_dir_changed = false;

                if std::env::var_os("WAYSTONE_DATA_DIR").is_none() {
                    if let Err(err) = set_autostart(launch_startup) {
                        autostart_err = Some(err.to_string());
                    }
                    let prev_custom = custom_data_dir_override().unwrap_or_default();
                    if new_data_dir != prev_custom {
                        let target = if new_data_dir.is_empty() {
                            None
                        } else {
                            Some(new_data_dir.as_str())
                        };
                        match set_custom_data_dir(target) {
                            Ok(()) => data_dir_changed = true,
                            Err(err) => data_dir_err = Some(err.to_string()),
                        }
                    }
                }
                let persist_autostart = autostart_err.is_none();
                let save_res = gw.update_config(|c| {
                    c.port = port;
                    c.idle_timeout_secs = idle;
                    c.minimize_to_tray = min_tray;
                    if persist_autostart {
                        c.launch_on_startup = launch_startup;
                    }
                    c.chrome_path = if chrome.is_empty() { None } else { Some(chrome) };
                });
                if save_res.is_ok() {
                    th.refresh();
                }
                if let Some(w) = ui_weak.upgrade() {
                    if let Err(err) = save_res {
                        set_banner(&w, true, format!("Could not save settings: {err}"));
                    } else if let Some(err) = data_dir_err {
                        set_banner(
                            &w,
                            true,
                            format!("Settings saved, but custom data folder update failed: {err}"),
                        );
                    } else if let Some(err) = autostart_err {
                        let scope = if cfg!(target_os = "macos") {
                            "LaunchAgent update failed"
                        } else if cfg!(target_os = "linux") {
                            "Linux autostart entry update failed"
                        } else {
                            "Windows startup registry update failed"
                        };
                        set_banner(&w, true, format!("Settings saved, but {scope}: {err}"));
                    } else if data_dir_changed {
                        set_banner(
                            &w,
                            false,
                            "Settings saved. Restart Waystone to switch to the updated data folder.",
                        );
                    } else if port != running_port {
                        set_banner(
                            &w,
                            false,
                            if zh_hk {
                                "已儲存新埠號。請重新啟動 Waystone 以套用；已連接的 AI 用戶端會在重啟後自動更新。"
                            } else {
                                "Port saved. Restart Waystone to apply it — connected AI clients are updated automatically on restart."
                            },
                        );
                    } else {
                        set_banner(&w, false, "Settings saved.");
                    }
                }
                lsf();
                rd();
            },
        );
    }

    {
        let gw = Arc::clone(&gateway);
        let ui_weak = ui.as_weak();
        ui.on_test_chrome_launch(move || {
            let cfg = gw.config_snapshot();
            let url = format!("http://127.0.0.1:{}/health", cfg.effective_port());
            let res = launch_in_chrome(&url, cfg.chrome_path.as_deref());
            if let Some(w) = ui_weak.upgrade() {
                match res {
                    Ok(()) => {
                        w.set_banner_is_error(false);
                        w.set_status_banner(format!("Launched Chrome to {url}").into());
                    }
                    Err(e) => {
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Failed to launch Chrome: {e}").into());
                    }
                }
            }
        });
    }

    let _toast_timer = {
        let ui_weak = ui.as_weak();
        let tracked = std::cell::RefCell::new(None::<(String, std::time::Instant)>);
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(500),
            move || {
                let Some(w) = ui_weak.upgrade() else {
                    return;
                };
                let cur = w.get_status_banner().to_string();
                if cur.is_empty() {
                    *tracked.borrow_mut() = None;
                    return;
                }
                let mut state = tracked.borrow_mut();
                match state.as_ref() {
                    Some((prev, shown_at)) if prev == &cur => {
                        let ttl = if cur.ends_with("...") || cur.ends_with('…') {
                            std::time::Duration::from_secs(15)
                        } else if w.get_banner_is_error() {
                            std::time::Duration::from_secs(8)
                        } else {
                            std::time::Duration::from_secs(4)
                        };
                        if shown_at.elapsed() >= ttl {
                            w.set_status_banner("".into());
                            *state = None;
                        }
                    }
                    _ => {
                        *state = Some((cur, std::time::Instant::now()));
                    }
                }
            },
        );
        timer
    };

    let gui_ctx = ctx::GuiContext {
        gateway: Arc::clone(&gateway),
        rt: rt_handle.clone(),
        ui_weak: ui.as_weak(),
    };
    doctor::wire_doctor_callbacks(&ui, gui_ctx.clone());
    approval::wire_approval_callbacks(&ui, gui_ctx.clone());
    settings_ext::wire_extended_callbacks(&ui, gui_ctx);

    if !start_minimized {
        ui.show()?;
    }
    slint::run_event_loop_until_quit()?;
    tray_handle.remove();
    rt_handle.block_on(gateway.shutdown_all());
    Ok(())
}

/// Human-readable server name for toasts (falls back to the raw id).
fn plugin_display_name(gw: &McpGateway, id: &str) -> String {
    gw.all_manifests()
        .into_iter()
        .find(|m| m.id == id)
        .map(|m| m.name)
        .unwrap_or_else(|| id.to_string())
}

fn set_banner(w: &WaystoneWindow, is_err: bool, msg: impl Into<String>) {
    helpers::set_banner(w, is_err, msg);
}

fn parse_agent_kind(id: &str) -> Option<waystone_core::AgentKind> {
    helpers::parse_agent_kind(id)
}

fn format_version_tag(raw: &str) -> String {
    let stripped = raw.trim().trim_start_matches(['v', 'V']);
    format!("v{stripped}")
}

fn strip_yaml_frontmatter(md: &str) -> &str {
    let trimmed = md.trim_start_matches('\u{feff}');
    let rest = if let Some(r) = trimmed.strip_prefix("---\r\n") {
        r
    } else if let Some(r) = trimmed.strip_prefix("---\n") {
        r
    } else {
        return trimmed.trim();
    };
    let end = rest
        .find("\n---\r\n")
        .map(|i| i + 5)
        .or_else(|| rest.find("\n---\n").map(|i| i + 4))
        .or_else(|| rest.find("\r\n---\r\n").map(|i| i + 6))
        .or_else(|| rest.find("\r\n---\n").map(|i| i + 5));
    match end {
        Some(offset) => {
            let body = rest[offset..].trim();
            if body.is_empty() {
                trimmed.trim()
            } else {
                body
            }
        }
        None => trimmed.trim(),
    }
}

fn format_synced_short(ts: Option<&str>, zh_hk: bool) -> String {
    let Some(raw) = ts.map(str::trim).filter(|s| !s.is_empty()) else {
        return if zh_hk {
            "內置 / 本機".to_string()
        } else {
            "Built-in / Local".to_string()
        };
    };
    let formatted = if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        dt.format("%Y-%m-%d %H:%M").to_string()
    } else if raw.len() >= 16
        && raw.is_char_boundary(10)
        && raw.is_char_boundary(11)
        && raw.is_char_boundary(16)
        && raw.as_bytes()[10] == b'T'
    {
        format!("{} {}", &raw[..10], &raw[11..16])
    } else {
        raw.to_string()
    };
    if zh_hk {
        format!("已同步 {formatted}")
    } else {
        format!("Synced {formatted}")
    }
}

fn sync_skill_dropdown_labels(w: &WaystoneWindow, zh_hk: bool) {
    let sort_options: Vec<SharedString> = if zh_hk {
        vec!["名稱".into(), "使用次數".into()]
    } else {
        vec!["Name".into(), "Usage".into()]
    };
    w.set_skill_sort_options(ModelRc::new(VecModel::from(sort_options)));

    let cur_cat = w.get_skill_selected_category().to_string();
    let new_cat = match cur_cat.as_str() {
        "" | "All Categories" | "所有分類" => Some(if zh_hk { "所有分類" } else { "All Categories" }),
        "Uncategorized" | "未分類" => Some(if zh_hk { "未分類" } else { "Uncategorized" }),
        _ => None,
    };
    if let Some(c) = new_cat {
        w.set_skill_selected_category(c.into());
    }

    let cur_owner = w.get_skill_selected_owner().to_string();
    if matches!(cur_owner.as_str(), "" | "All Owners" | "所有作者") {
        w.set_skill_selected_owner(if zh_hk { "所有作者" } else { "All Owners" }.into());
    }

    let cur_sort = w.get_skill_sort_by().to_string();
    let new_sort = if matches!(cur_sort.as_str(), "Usage" | "使用次數") {
        if zh_hk { "使用次數" } else { "Usage" }
    } else if zh_hk {
        "名稱"
    } else {
        "Name"
    };
    w.set_skill_sort_by(new_sort.into());
}

fn open_plugin_config_drawer(
    w: &WaystoneWindow,
    gw: &Arc<McpGateway>,
    pid: &str,
    for_add: bool,
) {
    let cfg = gw.config_snapshot();
    let dirs = cfg
        .plugins
        .get(pid)
        .map(|c| c.allowed_dirs.join(";"))
        .unwrap_or_default();
    let manifest = gw.all_manifests().into_iter().find(|m| m.id == pid);
    let (
        pname,
        instructions,
        setup_url,
        secret_keys,
        selected_key,
        secret_label,
        has_secret,
        is_oauth,
    ) = match manifest {
        Some(m) => {
            let is_oauth = matches!(
                &m.runtime,
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::OAuth2 { .. },
                    ..
                }
            );
            let (skeys, sel_k, sec_lbl, has_sec) = match &m.runtime {
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::BearerSecret { secret_key, hint }
                        | AuthMode::HeaderSecret { secret_key, hint, .. },
                    ..
                } => (
                    vec![SharedString::from(secret_key.as_str())],
                    secret_key.clone(),
                    format!("{secret_key} — {hint}"),
                    true,
                ),
                PluginRuntime::RemoteHttp {
                    auth_mode: AuthMode::OAuth2 { .. },
                    ..
                } => (
                    vec![SharedString::from("PAT")],
                    "PAT".to_string(),
                    "Optional Personal Access Token (fallback)".into(),
                    true,
                ),
                PluginRuntime::Stdio { env_keys, .. } if !env_keys.is_empty() => {
                    let keys: Vec<SharedString> =
                        env_keys.iter().map(|k| SharedString::from(k.as_str())).collect();
                    let first = env_keys[0].clone();
                    (keys, first.clone(), first, true)
                }
                _ => (Vec::new(), String::new(), String::new(), false),
            };
            (
                m.name,
                m.setup_instructions.unwrap_or_default(),
                m.setup_url.unwrap_or_default(),
                skeys,
                sel_k,
                sec_lbl,
                has_sec,
                is_oauth,
            )
        }
        None => (
            pid.to_string(),
            String::new(),
            String::new(),
            Vec::new(),
            String::new(),
            String::new(),
            false,
            false,
        ),
    };
    let existing_oauth_cid = if is_oauth {
        gw.resolved_oauth_client_id(pid).unwrap_or_default()
    } else {
        String::new()
    };
    w.set_show_plugin_tools(false);
    w.set_selected_plugin_id(pid.into());
    w.set_selected_plugin_name(pname.into());
    w.set_selected_plugin_instructions(instructions.into());
    w.set_selected_plugin_setup_url(setup_url.into());
    w.set_selected_plugin_secret_keys(ModelRc::new(VecModel::from(secret_keys)));
    w.set_selected_plugin_secret_key(selected_key.into());
    w.set_selected_plugin_secret_label(secret_label.into());
    w.set_selected_plugin_has_secret(has_secret);
    w.set_selected_plugin_is_oauth(is_oauth);
    w.set_selected_plugin_is_google_oauth(is_oauth && pid.starts_with("google-"));
    w.set_selected_plugin_auth_required_to_add(for_add);
    w.set_selected_plugin_google_json_input("".into());
    let desktop_global_input = gw
        .config_snapshot()
        .plugins
        .get("desktop-pilot")
        .and_then(|p| p.env.get("WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT"))
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off"
            )
        })
        .unwrap_or(true);
    let desktop_safety_gate = gw
        .config_snapshot()
        .plugins
        .get("desktop-pilot")
        .and_then(|p| p.env.get("WAYSTONE_DESKTOP_SAFETY_GATE"))
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false);
    w.set_selected_plugin_is_filesystem(pid == "filesystem");
    w.set_selected_plugin_is_desktop_pilot(pid == "desktop-pilot");
    w.set_selected_plugin_desktop_global_input(desktop_global_input);
    w.set_selected_plugin_desktop_safety_gate(desktop_safety_gate);
    w.set_selected_plugin_oauth_client_id(existing_oauth_cid.into());
    w.set_selected_plugin_oauth_client_secret("".into());
    w.set_selected_plugin_secret_input("".into());
    w.set_selected_plugin_dirs_input(dirs.into());
    refresh_config_oauth_accounts(w, gw, pid);
    w.set_selected_plugin_oauth_account_label("".into());
    w.set_show_plugin_config(true);
}

fn refresh_config_oauth_accounts(w: &WaystoneWindow, gw: &McpGateway, pid: &str) {
    let accounts: Vec<SharedString> = gw
        .list_plugin_oauth_accounts(pid)
        .into_iter()
        .map(Into::into)
        .collect();
    let active = gw.active_plugin_oauth_account(pid).unwrap_or_default();
    w.set_selected_plugin_oauth_accounts(ModelRc::new(VecModel::from(accounts)));
    w.set_selected_plugin_active_oauth_account(active.into());
}

fn populate_inspector_drawer(w: &WaystoneWindow, gw: &McpGateway, rt: &Handle, pid: &str) {
    let pname = gw
        .all_manifests()
        .into_iter()
        .find(|m| m.id == pid)
        .map(|m| m.name)
        .unwrap_or_else(|| pid.to_string());
    let cfg = gw.config_snapshot();
    let pcfg = cfg.plugins.get(pid);
    let read_only = pcfg.map(|p| p.read_only_mode).unwrap_or(false);
    let disabled: BTreeSet<&str> = pcfg
        .map(|p| p.disabled_tools.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let tools = gw
        .db()
        .list_tools_for_plugins(&[pid.to_string()])
        .unwrap_or_default();
    let rows: Vec<ToolInspectorRow> = tools
        .into_iter()
        .map(|t| {
            let is_write = is_write_or_destructive_tool(&t.tool_name);
            let sample_json = sample_arguments_from_schema(&t.input_schema);
            ToolInspectorRow {
                enabled: !disabled.contains(t.tool_name.as_str()),
                is_write,
                sample_json: sample_json.into(),
                qualified_name: t.qualified_name.into(),
                tool_name: t.tool_name.into(),
                description: t.description.into(),
            }
        })
        .collect();
    let logs: Vec<SharedString> = rt
        .block_on(gw.get_plugin_logs(pid))
        .into_iter()
        .map(Into::into)
        .collect();

    w.set_inspected_plugin_id(pid.into());
    w.set_inspected_plugin_name(pname.into());
    w.set_inspected_plugin_read_only(read_only);
    w.set_inspected_plugin_tools(ModelRc::new(VecModel::from(rows)));
    w.set_inspected_plugin_logs(ModelRc::new(VecModel::from(logs)));
}

fn trigger_update_check(
    ui_weak: &slint::Weak<WaystoneWindow>,
    rt: &Handle,
    latest_update: &Arc<Mutex<Option<UpdateInfo>>>,
    silent_if_up_to_date: bool,
) {
    if let Some(w) = ui_weak.upgrade() {
        if !silent_if_up_to_date {
            w.set_update_busy(true);
            w.set_update_status_text("Checking GitHub releases...".into());
        }
    }
    let w_copy = ui_weak.clone();
    let upd_arc = Arc::clone(latest_update);
    rt.spawn(async move {
        let res = check_for_updates(CURRENT_RELEASE_VERSION).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = w_copy.upgrade() else { return };
            w.set_update_busy(false);
            match res {
                Ok(UpdateCheckResult::Available(info)) => {
                    let display_ver = format_version_tag(&info.tag);
                    w.set_update_latest_version(display_ver.clone().into());
                    w.set_update_release_url(info.release_url.clone().into());
                    w.set_update_notes_preview(info.notes_preview.clone().into());
                    w.set_update_status_text(
                        format!("New release {display_ver} is available.").into(),
                    );
                    *upd_arc.lock().unwrap_or_else(|e| e.into_inner()) = Some(info);
                    w.set_update_available(true);
                    w.set_update_dismissed(false);
                }
                Ok(UpdateCheckResult::UpToDate { latest, .. }) => {
                    *upd_arc.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    w.set_update_available(false);
                    if !silent_if_up_to_date {
                        w.set_update_status_text(
                            format!("Up to date (latest: {}).", format_version_tag(&latest)).into(),
                        );
                    }
                }
                Err(e) => {
                    if !silent_if_up_to_date {
                        w.set_update_status_text(format!("Check failed: {e}").into());
                        w.set_banner_is_error(true);
                        w.set_status_banner(format!("Update check failed: {e}").into());
                    }
                }
            }
        });
    });
}

fn current_skill_filter(w: &WaystoneWindow, tags: &BTreeSet<String>) -> (SkillFilter, bool) {
    let q = w.get_skill_search().to_string();
    let cat_sel = w.get_skill_selected_category().to_string();
    let owner_sel = w.get_skill_selected_owner().to_string();
    let tags_vec: Vec<String> = tags.iter().cloned().collect();

    let category = match cat_sel.as_str() {
        "" | "All Categories" | "所有分類" => None,
        "Uncategorized" | "未分類" => {
            Some(waystone_skills::catalog::UNCATEGORIZED_FILTER.to_string())
        }
        other => Some(other.to_string()),
    };
    let owner = match owner_sel.as_str() {
        "" | "All Owners" | "所有作者" => None,
        other => Some(other.to_string()),
    };

    let has_filters = !q.trim().is_empty()
        || !tags_vec.is_empty()
        || category.is_some()
        || owner.is_some();

    let filter = SkillFilter {
        q: if q.trim().is_empty() { None } else { Some(q) },
        tags: tags_vec,
        category,
        owner,
        plugin: None,
        source: None,
        available_only: None,
    };
    (filter, has_filters)
}

fn apply_selected_skill_detail(
    w: &WaystoneWindow,
    detail: &SkillDetail,
    zh_hk: bool,
) {
    let deletable = detail.source.starts_with("link") || detail.source.starts_with("import:");
    let file_rows: Vec<SharedString> = detail
        .files
        .iter()
        .map(|f| SharedString::from(f.rel_path.clone()))
        .collect();
    let raw_content = detail.content.as_deref().unwrap_or("");
    let cleaned_content = strip_yaml_frontmatter(raw_content);
    let cat_label = detail
        .category
        .as_deref()
        .unwrap_or(if zh_hk { "未分類" } else { "Uncategorized" });
    let synced_label = format_synced_short(detail.last_synced_at.as_deref(), zh_hk);

    w.set_selected_skill_qname(detail.qualified_name.clone().into());
    w.set_selected_skill_name(detail.name.clone().into());
    w.set_selected_skill_owner(detail.owner.clone().into());
    w.set_selected_skill_category(cat_label.into());
    w.set_selected_skill_tags(detail.tags.join(", ").into());
    w.set_selected_skill_usage(detail.usage_count as i32);
    w.set_selected_skill_available(detail.available);
    w.set_selected_skill_synced(synced_label.into());
    w.set_selected_skill_url(detail.source_url.clone().unwrap_or_default().into());
    w.set_selected_skill_meta(
        format!(
            "Owner: {}  |  Category: {}  |  Usage: {}",
            detail.owner, cat_label, detail.usage_count
        )
        .into(),
    );
    w.set_selected_skill_content(cleaned_content.into());
    w.set_selected_skill_deletable(deletable);
    w.set_selected_skill_files(ModelRc::new(VecModel::from(file_rows)));
}

fn clear_selected_skill_detail(w: &WaystoneWindow) {
    w.set_selected_skill_qname("".into());
    w.set_selected_skill_name("".into());
    w.set_selected_skill_owner("".into());
    w.set_selected_skill_category("".into());
    w.set_selected_skill_tags("".into());
    w.set_selected_skill_usage(0);
    w.set_selected_skill_available(true);
    w.set_selected_skill_synced("".into());
    w.set_selected_skill_url("".into());
    w.set_selected_skill_meta("".into());
    w.set_selected_skill_content("".into());
    w.set_selected_skill_deletable(false);
    w.set_selected_skill_files(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_version_tag_never_produces_double_v_prefix() {
        assert_eq!(format_version_tag("0.1.0-beta.26"), "v0.1.0-beta.26");
        assert_eq!(format_version_tag("v0.1.0-beta.26"), "v0.1.0-beta.26");
        assert_eq!(format_version_tag("V0.1.0-beta.26"), "v0.1.0-beta.26");
        assert_eq!(format_version_tag("  vv1.2.3  "), "v1.2.3");
    }

    #[test]
    fn format_synced_short_handles_multibyte_utf8_without_panicking() {
        // Multi-byte UTF-8 where byte 10 happens to be 0x54 ('T') or inside a multi-byte char
        let tricky = "中文中文中文中文"; // >16 bytes, byte 10 is inside a UTF-8 char
        assert_eq!(format_synced_short(Some(tricky), false), format!("Synced {tricky}"));

        // Construct a string where byte 10 is ASCII 'T' (0x54) but byte 16 splits a multi-byte char
        let mut tricky2 = String::from("0123456789T1234");
        tricky2.push('中'); // bytes 15, 16, 17
        assert_eq!(format_synced_short(Some(&tricky2), false), format!("Synced {tricky2}"));

        // Valid RFC3339 formats cleanly
        assert_eq!(
            format_synced_short(Some("2026-12-26T08:30:00Z"), false),
            "Synced 2026-12-26 08:30"
        );
        assert_eq!(format_synced_short(None, true), "內置 / 本機");
    }
}
