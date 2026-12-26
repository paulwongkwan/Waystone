use anyhow::Result;
use serde_json::json;
use std::collections::HashSet;
use std::path::Path;
use waystone_core::{AgentGuidanceMode, AppConfig, PluginManifest};

use crate::detect::{all_agent_kinds, detect_all_agents_with_env, WindowsEnvDirs};
use crate::inject::config_io::{atomic_write_if_changed, with_path_lock};
use crate::registry::{agent_spec_with_config, AgentSpec, RouterRuleTarget};

pub const WAYSTONE_RULE_START: &str = "<!-- waystone:rule:start -->";
pub const WAYSTONE_RULE_END: &str = "<!-- waystone:rule:end -->";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RouterTokenEstimates {
    pub skill_always_on: usize,
    pub skill_on_demand: usize,
    pub rule_always_on: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RouterSyncReport {
    pub connected_supported: usize,
    pub changed_agents: usize,
}

pub const GATEWAY_META_TOOLS: [&str; 2] = ["search_tools", "call_tool"];

fn sanitize_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Estimates approximate prompt token count (~4 chars/token).
pub fn estimate_tokens(text: &str) -> usize {
    let chars = text.chars().count();
    if chars == 0 {
        0
    } else {
        chars.div_ceil(4)
    }
}

fn router_skill_description(enabled_plugins: &[PluginManifest]) -> String {
    if enabled_plugins.is_empty() {
        "Always check Waystone (`search_tools`) whenever you need external tools, integrations, or domain playbooks instead of guessing.".to_string()
    } else {
        let summary: Vec<String> = enabled_plugins
            .iter()
            .map(|p| {
                format!(
                    "{} ({})",
                    sanitize_single_line(&p.name),
                    sanitize_single_line(&p.category)
                )
            })
            .collect();
        format!(
            "Use Waystone MCP (search_tools -> call_tool) whenever a task involves any currently enabled integration: {}. Always check Waystone before saying an integration is unavailable.",
            summary.join(", ")
        )
    }
}

/// Renders the dynamic `waystone-gateway/SKILL.md` router skill embedding currently enabled plugins.
pub fn render_router_skill_md(enabled_plugins: &[PluginManifest]) -> String {
    let description = router_skill_description(enabled_plugins);

    let mut body = String::from(
        "# Waystone Skill & MCP Gateway Router\n\n\
         Waystone exposes a 2-tool Code Mode discovery & execution surface for all enabled MCP plugins and Skills:\n\n\
         1. **Discover Tools & Skills**: Call `search_tools` with keywords (or optional `plugin` / `kind` filter) to find MCP tools (compact TypeScript signatures) and `SKILL.md` playbooks in one call.\n\
         2. **Load Playbooks (Skills)**: Two-step discovery — first call `search_tools` with `{\"kind\": \"skills\"}` to list loadable `qualified_name` values, then call `call_tool` with `{\"name\": \"skill:<qualified_name>\"}` (or `waystone__load_skill`). Note: `waystone-gateway` is this local client-side router guide, not an indexed catalog skill.\n\
         3. **Execute Single Tools**: `qualified_name` values returned by `search_tools` (e.g. `cloudflare__docs`) are **not** direct top-level MCP tools. Call `call_tool` with `{\"name\": \"<plugin>__<tool>\", \"arguments\": {...}}`.\n\
         4. **Code Mode (Chain & Filter)**: Call `call_tool` with `{\"code\": \"...\"}` (optional `timeout_ms`, default 15000) to run Waystone's local sandboxed async JavaScript. All helpers are **async** and must be `await`ed: `call`, `search`, `loadSkill`, `readResult`, `saveVar` (`null` clears), `getVar`, `deleteVar`, `listVars` (plus sync `console`, `performance`; top-level `return` supported). Prefer `code` mode for `list_*`/`search_*`/`query_*` or multi-step workflows so raw payloads stay out of context. Do **not** confuse Waystone Code Mode with upstream tools that also take a `code` argument (e.g. `cloudflare__search` / `cloudflare__execute` run remotely in Cloudflare's Worker sandbox and expect `async () => { ... }` using `spec.paths` or `cloudflare.request(...)`, never Waystone globals).\n\
         5. **Large Output Scratchpad**: Single-call outputs over 12 KB are truncated into a scratchpad ID (`res_N`) with a preview. Pass `\"raw\": true` to bypass, or read/filter via `await readResult(\"res_N\")` in Waystone Code Mode.\n\
         6. **Resources & Prompts**: `resources/list` and `prompts/list` expose active catalog skills only and intentionally return empty arrays (`[]`) when no catalog skills are active.\n\n\
         ## Managing MCP Servers (On-Demand `waystone__*` Tools)\n\n\
         Discover via `search_tools` (`plugin: \"waystone\"`) and invoke with `call_tool`:\n\
         - **Enable a catalog or existing plugin**: `waystone__add_plugin` with `{\"name\": \"<plugin_id_or_name>\"}`.\n\
         - **Add a custom Stdio / HTTP / JSON MCP server**: `waystone__add_plugin` with `command`/`args`, `url`, or `json` (`{\"mcpServers\": {...}}`).\n\
         - **Disable/detach a plugin**: `waystone__remove_plugin` with `{\"name\": \"<plugin_id_or_name>\"}` (pass `\"delete_custom\": true` to delete a custom server permanently).\n\
         - After `waystone__add_plugin`, call `search_tools` to discover the newly indexed tools.\n",
    );

    if !enabled_plugins.is_empty() {
        body.push_str("\n## Currently Enabled MCP Servers in Waystone\n\n");
        for p in enabled_plugins {
            body.push_str(&format!(
                "- **{}** (`{}`, {}): {}\n",
                sanitize_single_line(&p.name),
                sanitize_single_line(&p.id),
                sanitize_single_line(&p.category),
                sanitize_single_line(&p.description),
            ));
        }
    }

    let frontmatter = serde_yaml::to_string(&serde_json::json!({
        "name": "waystone-gateway",
        "description": description,
    }))
    .unwrap_or_else(|_| "name: waystone-gateway\n".to_string());
    let fm_body = frontmatter.trim_start_matches("---\n").trim_end();
    format!("---\n{fm_body}\n---\n\n{body}")
}

/// Renders a compact, always-on routing rule (~80–120 tokens) for agents that support global rule injection.
pub fn render_router_rule_md(config: &AppConfig, enabled_plugins: &[PluginManifest]) -> String {
    let mut out = String::from("# Waystone Rule\n");
    if enabled_plugins.is_empty() {
        out.push_str("- Active MCPs: none yet (`waystone__add_plugin` via `call_tool` enables servers).\n");
    } else {
        let names: Vec<String> = enabled_plugins
            .iter()
            .map(|p| sanitize_single_line(&p.name))
            .collect();
        let joined = if names.len() > 24 {
            let head = names[..24].join(", ");
            format!("{head}, +{} more", names.len() - 24)
        } else {
            names.join(", ")
        };
        out.push_str(&format!("- Active MCPs: {joined}.\n"));
    }
    let _ = config;
    out.push_str(
        "- Routing: Check Waystone (`search_tools` -> `call_tool`, prefer `code` mode for `list_*`/filtering) before browser/CLI workarounds or saying listed services are unavailable. Open `waystone-gateway` skill for full steps.\n\
         - Manage MCPs: Call `waystone__add_plugin` / `waystone__remove_plugin` via `call_tool` (or `skill:<qualified_name>` for playbooks).\n",
    );
    out
}

/// Returns approximate token estimates for the router skill and compact rule.
pub fn router_token_estimates(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
) -> RouterTokenEstimates {
    let full_skill = render_router_skill_md(enabled_plugins);
    let desc = router_skill_description(enabled_plugins);
    let stub = format!("name: waystone-gateway\ndescription: {desc}\n");
    let rule = render_router_rule_md(config, enabled_plugins);
    RouterTokenEstimates {
        skill_always_on: estimate_tokens(&stub),
        skill_on_demand: estimate_tokens(&full_skill),
        rule_always_on: estimate_tokens(&rule),
    }
}

fn normalize_nl(s: &str, nl: &str) -> String {
    if nl == "\r\n" {
        s.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        s.replace("\r\n", "\n")
    }
}

pub(crate) fn upsert_fenced_section(existing: &str, body: &str) -> String {
    let nl = if existing.contains("\r\n") { "\r\n" } else { "\n" };
    let body_norm = normalize_nl(body.trim_end(), nl);
    let block = format!("{WAYSTONE_RULE_START}{nl}{body_norm}{nl}{WAYSTONE_RULE_END}");
    if let Some(start) = existing.find(WAYSTONE_RULE_START) {
        if let Some(end_rel) = existing[start..].find(WAYSTONE_RULE_END) {
            let end = start + end_rel + WAYSTONE_RULE_END.len();
            let before = existing[..start].trim_end_matches(['\r', '\n']);
            let after = existing[end..].trim_start_matches(['\r', '\n']);
            let mut out = String::new();
            if !before.is_empty() {
                out.push_str(before);
                out.push_str(nl);
                out.push_str(nl);
            }
            out.push_str(&block);
            if !after.is_empty() {
                out.push_str(nl);
                out.push_str(nl);
                out.push_str(after);
                if !after.ends_with('\n') {
                    out.push_str(nl);
                }
            } else {
                out.push_str(nl);
            }
            return out;
        }
        // Malformed fence (start marker without a subsequent end marker): never append
        // a second block, or a future sync/remove would span across user content.
        tracing::warn!(
            "Skipping Waystone rule upsert: found {WAYSTONE_RULE_START} without matching {WAYSTONE_RULE_END}"
        );
        return existing.to_string();
    }

    let trimmed = existing.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        format!("{block}{nl}")
    } else {
        format!("{trimmed}{nl}{nl}{block}{nl}")
    }
}

/// Removes the fenced Waystone rule block. If `WAYSTONE_RULE_START` appears without a matching
/// `WAYSTONE_RULE_END`, leaves the file intact instead of truncating user content to EOF.
pub(crate) fn remove_fenced_section(existing: &str) -> Option<String> {
    let nl = if existing.contains("\r\n") { "\r\n" } else { "\n" };
    let Some(start) = existing.find(WAYSTONE_RULE_START) else {
        let t = existing.trim();
        return if t.is_empty() {
            None
        } else {
            Some(existing.to_string())
        };
    };
    let Some(rel) = existing[start..].find(WAYSTONE_RULE_END) else {
        // Malformed fence without closing tag: never truncate user content to EOF.
        return if existing.trim().is_empty() {
            None
        } else {
            Some(existing.to_string())
        };
    };
    let end = start + rel + WAYSTONE_RULE_END.len();
    let before = existing[..start].trim_end_matches(['\r', '\n']);
    let after = existing[end..].trim_start_matches(['\r', '\n']);
    match (before.is_empty(), after.is_empty()) {
        (true, true) => None,
        (false, true) => Some(format!("{before}{nl}")),
        (true, false) => Some(format!("{after}{nl}")),
        (false, false) => Some(format!("{before}{nl}{nl}{after}{nl}")),
    }
}

fn remove_file_and_empty_parents(path: &Path, stop_at: Option<&Path>) -> bool {
    let mut removed = false;
    if path.exists() && std::fs::remove_file(path).is_ok() {
        removed = true;
    }
    let mut cur = path.parent();
    while let Some(dir) = cur {
        if stop_at.is_some_and(|s| dir == s) {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
    removed
}

fn cleanup_legacy_or_plugin_rule_dir(pdir: &Path) -> bool {
    let mut changed = false;
    let rules_dir = pdir.join("rules");
    let agents_md = rules_dir.join("AGENTS.md");
    if agents_md.exists() && std::fs::remove_file(agents_md).is_ok() {
        changed = true;
    }
    if rules_dir.is_dir() {
        let _ = std::fs::remove_dir(rules_dir);
    }
    let plugin_json = pdir.join("plugin.json");
    if plugin_json.exists() && std::fs::remove_file(plugin_json).is_ok() {
        changed = true;
    }
    if pdir.is_dir() {
        let _ = std::fs::remove_dir(pdir);
    }
    changed
}

fn write_router_rule(target: &RouterRuleTarget, rule_md: &str) -> Result<bool> {
    match target {
        RouterRuleTarget::AntigravityPlugin { plugin_dir } => {
            let rules_dir = plugin_dir.join("rules");
            std::fs::create_dir_all(&rules_dir)?;
            let manifest = json!({
                "name": "waystone-router",
                "description": "Dynamic always-on Waystone MCP routing and safety boundaries."
            });
            let c1 = atomic_write_if_changed(
                &plugin_dir.join("plugin.json"),
                &format!("{}\n", serde_json::to_string_pretty(&manifest)?),
            )?;
            let c2 = atomic_write_if_changed(&rules_dir.join("AGENTS.md"), rule_md)?;
            Ok(c1 || c2)
        }
        RouterRuleTarget::StandaloneFile { path } => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            atomic_write_if_changed(path, rule_md)
        }
        RouterRuleTarget::CopilotInstructions { path } => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let content = format!("---\napplyTo: \"**\"\n---\n\n{rule_md}");
            atomic_write_if_changed(path, &content)
        }
        RouterRuleTarget::KiroSteering { path } => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let content = format!("---\ninclusion: always\n---\n\n{rule_md}");
            atomic_write_if_changed(path, &content)
        }
        RouterRuleTarget::FencedSection { path } => with_path_lock(path, || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let existing = if path.is_file() {
                std::fs::read_to_string(path)?
            } else {
                String::new()
            };
            let updated = upsert_fenced_section(&existing, rule_md);
            atomic_write_if_changed(path, &updated)
        }),
    }
}

fn remove_router_rule(target: &RouterRuleTarget) -> bool {
    match target {
        RouterRuleTarget::AntigravityPlugin { plugin_dir } => {
            cleanup_legacy_or_plugin_rule_dir(plugin_dir)
        }
        RouterRuleTarget::StandaloneFile { path }
        | RouterRuleTarget::CopilotInstructions { path }
        | RouterRuleTarget::KiroSteering { path } => {
            remove_file_and_empty_parents(path, path.parent().and_then(|p| p.parent()))
        }
        RouterRuleTarget::FencedSection { path } => with_path_lock(path, || {
            if !path.is_file() {
                return false;
            }
            let Ok(existing) = std::fs::read_to_string(path) else {
                return false;
            };
            if !existing.contains(WAYSTONE_RULE_START) {
                return false;
            }
            match remove_fenced_section(&existing) {
                Some(cleaned) => atomic_write_if_changed(path, &cleaned).unwrap_or(false),
                None => std::fs::remove_file(path).is_ok(),
            }
        }),
    }
}

fn remove_router_skill(spec: &AgentSpec) -> bool {
    if let Some(dir) = &spec.router_skill_dir {
        let skill_file = dir.join("SKILL.md");
        if skill_file.exists() {
            let removed = std::fs::remove_file(skill_file).is_ok();
            let _ = std::fs::remove_dir(dir);
            return removed;
        }
    }
    false
}

pub(crate) fn router_rule_key(target: &RouterRuleTarget) -> &Path {
    match target {
        RouterRuleTarget::AntigravityPlugin { plugin_dir } => plugin_dir.as_path(),
        RouterRuleTarget::StandaloneFile { path }
        | RouterRuleTarget::CopilotInstructions { path }
        | RouterRuleTarget::KiroSteering { path }
        | RouterRuleTarget::FencedSection { path } => path.as_path(),
    }
}

pub(crate) fn remove_router_artifacts(
    spec: &AgentSpec,
    protected_skill_dirs: &HashSet<std::path::PathBuf>,
    protected_rule_keys: &HashSet<std::path::PathBuf>,
) -> bool {
    let mut changed = false;
    if let Some(dir) = &spec.router_skill_dir {
        if !protected_skill_dirs.contains(dir) && remove_router_skill(spec) {
            changed = true;
        }
    }
    if let Some(target) = &spec.router_rule_target {
        let key = router_rule_key(target);
        if !protected_rule_keys.contains(key) && remove_router_rule(target) {
            changed = true;
        }
    }
    changed
}

struct SyncWriteTracker {
    wanted_skill_dirs: HashSet<std::path::PathBuf>,
    wanted_rule_keys: HashSet<std::path::PathBuf>,
    written_skill_dirs: HashSet<std::path::PathBuf>,
    written_rule_keys: HashSet<std::path::PathBuf>,
}

fn write_router_artifacts_with_guards(
    spec: &AgentSpec,
    mode: AgentGuidanceMode,
    skill_md: &str,
    rule_md: &str,
    tracker: &mut SyncWriteTracker,
) -> Result<bool> {
    let mut changed = false;

    if let Some(skill_dir) = &spec.router_skill_dir {
        if mode.wants_skill() {
            if tracker.written_skill_dirs.insert(skill_dir.clone()) {
                std::fs::create_dir_all(skill_dir)?;
                if atomic_write_if_changed(&skill_dir.join("SKILL.md"), skill_md)? {
                    changed = true;
                }
            }
        } else if !tracker.wanted_skill_dirs.contains(skill_dir) && remove_router_skill(spec) {
            changed = true;
        }
    }

    if let Some(rule_target) = &spec.router_rule_target {
        let key = router_rule_key(rule_target).to_path_buf();
        if mode.wants_rule() {
            if tracker.written_rule_keys.insert(key) && write_router_rule(rule_target, rule_md)? {
                changed = true;
            }
        } else if !tracker.wanted_rule_keys.contains(&key) && remove_router_rule(rule_target) {
            changed = true;
        }
    }

    Ok(changed)
}

/// Re-writes or removes dynamic router skills & brief rules for all connected agents
/// whenever Waystone starts, plugins/safety change, or the monitor heals drift.
pub fn sync_connected_agent_routers(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
) -> Result<usize> {
    sync_connected_agent_routers_with_env(config, enabled_plugins, &WindowsEnvDirs::from_system())
}

pub fn sync_connected_agent_routers_report(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
) -> Result<RouterSyncReport> {
    sync_connected_agent_routers_with_report_env(
        config,
        enabled_plugins,
        &WindowsEnvDirs::from_system(),
    )
}

pub fn sync_connected_agent_routers_with_env(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    env: &WindowsEnvDirs,
) -> Result<usize> {
    Ok(sync_connected_agent_routers_with_report_env(config, enabled_plugins, env)?
        .connected_supported)
}

pub fn sync_connected_agent_routers_with_report_env(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    env: &WindowsEnvDirs,
) -> Result<RouterSyncReport> {
    let statuses = detect_all_agents_with_env(config, env, false);
    let mut wanted_skill_dirs = HashSet::new();
    let mut wanted_rule_keys = HashSet::new();
    for kind in all_agent_kinds() {
        let Some(status) = statuses.iter().find(|s| s.kind == kind) else {
            continue;
        };
        if !status.connected {
            continue;
        }
        let spec = agent_spec_with_config(kind, config, env);
        let mode = config.effective_guidance_mode(kind);
        if mode.wants_skill() {
            if let Some(dir) = spec.router_skill_dir {
                wanted_skill_dirs.insert(dir);
            }
        }
        if mode.wants_rule() {
            if let Some(target) = spec.router_rule_target {
                wanted_rule_keys.insert(router_rule_key(&target).to_path_buf());
            }
        }
    }

    let skill_md = render_router_skill_md(enabled_plugins);
    let rule_md = render_router_rule_md(config, enabled_plugins);
    let mut tracker = SyncWriteTracker {
        wanted_skill_dirs,
        wanted_rule_keys,
        written_skill_dirs: HashSet::new(),
        written_rule_keys: HashSet::new(),
    };

    let mut report = RouterSyncReport::default();
    for kind in all_agent_kinds() {
        let Some(status) = statuses.iter().find(|s| s.kind == kind) else {
            continue;
        };
        if !status.connected || (!status.router_skill_supported && !status.router_rule_supported) {
            continue;
        }
        let spec = agent_spec_with_config(kind, config, env);
        if write_router_artifacts_with_guards(
            &spec,
            config.effective_guidance_mode(kind),
            &skill_md,
            &rule_md,
            &mut tracker,
        )? {
            report.changed_agents += 1;
        }
        report.connected_supported += 1;
    }
    Ok(report)
}
