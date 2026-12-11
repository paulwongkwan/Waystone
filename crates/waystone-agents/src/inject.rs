use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use toml_edit::{Array, DocumentMut, Item, Table, Value as TomlValue};
use waystone_core::{AgentGuidanceMode, AgentKind, AgentTransport, AppConfig, PluginManifest};

use crate::detect::{
    agent_spec, all_agent_kinds, detect_all_agents_with_env, detect_connected_transport,
    AgentSpec, ConfigFormat, RouterRuleTarget, WindowsEnvDirs,
};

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

pub const GATEWAY_META_TOOLS: [&str; 5] = [
    "search_tools",
    "call_tool",
    "load_skill",
    "add_tool",
    "remove_tool",
];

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
         Waystone exposes a compact, zero-bloat discovery surface for all enabled MCP plugins and Skills:\n\n\
         1. **Discover Tools & Skills**: Call `search_tools` with keywords (or optional `plugin` / `kind` filter) to find both MCP tools and `SKILL.md` playbooks in one call.\n\
         2. **Load Playbooks (Skills)**: Call `load_skill` with `qualified_name` to read a full `SKILL.md` procedure on demand.\n\
         3. **Execute Tools**: Call `call_tool` with the returned `qualified_name` (`<plugin>__<tool>`) and JSON `arguments`.\n\
         4. **Attach / Add / Remove MCPs**: Call `add_tool` to attach another catalog plugin or add a custom MCP server (`command`, `url`, or `json`), and `remove_tool` to detach or delete one.\n\n\
         ## Managing MCP Servers (`add_tool` / `remove_tool`)\n\n\
         - **Enable a catalog or existing plugin**: `add_tool` with `{\"name\": \"<plugin_id_or_name>\"}` (for example, `{\"name\": \"github\"}` or `{\"name\": \"gflow\"}`).\n\
         - **Add a custom Stdio MCP server**: `add_tool` with `{\"name\": \"...\", \"command\": \"npx\", \"args\": [\"-y\", \"...\"], \"env\": {\"KEY\": \"...\"}}` (`attach` defaults to `true`).\n\
         - **Add a custom Remote HTTP MCP server**: `add_tool` with `{\"name\": \"...\", \"url\": \"https://.../mcp\", \"auth_mode\": \"none\"|\"oauth2\"|\"bearer\", \"bearer_token\": \"...\"}`.\n\
         - **Import raw MCP JSON**: `add_tool` with `{\"json\": \"{\\\"mcpServers\\\": {...}}\"}` (supports `mcpServers`, `servers`, or single `{command/url}` objects).\n\
         - **Disable/detach a plugin**: `remove_tool` with `{\"name\": \"<plugin_id_or_name>\"}`.\n\
         - **Permanently delete a custom plugin**: `remove_tool` with `{\"name\": \"<plugin_id_or_name>\", \"delete_custom\": true}`.\n\
         - After `add_tool`, call `search_tools` to discover the newly indexed tools.\n",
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

    format!(
        "---\n\
         name: waystone-gateway\n\
         qualifiedName: waystone/waystone-gateway\n\
         owner: waystone\n\
         category: gateway\n\
         tags: [mcp, skills, discovery]\n\
         version: \"1.1\"\n\
         description: >-\n  {description}\n\
         ---\n\
         {body}"
    )
}

/// Renders the ultra-brief always-on Waystone Rule enforcing active routing overrides and safety boundaries.
pub fn render_router_rule_md(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    skill_also_installed: bool,
) -> String {
    let mut out = String::from("# Waystone Rule\n");
    let skill_hint = if skill_also_installed {
        " Open `waystone-gateway` skill for full steps."
    } else {
        ""
    };

    if enabled_plugins.is_empty() {
        out.push_str(&format!(
            "- Routing: Check Waystone (`search_tools` / `add_tool` / `remove_tool`) for external tools.{skill_hint}\n"
        ));
    } else {
        let compact_names_only = enabled_plugins.len() > 8;
        let list: Vec<String> = enabled_plugins
            .iter()
            .map(|p| {
                let name = sanitize_single_line(&p.name);
                if compact_names_only {
                    name
                } else {
                    format!("{name} (`{}`)", sanitize_single_line(&p.id))
                }
            })
            .collect();
        out.push_str(&format!("- Active MCPs: {}.\n", list.join(", ")));
        out.push_str(&format!(
            "- Routing: Check Waystone (`search_tools` -> `call_tool`) before browser/CLI workarounds or saying listed services are unavailable.{skill_hint}\n"
        ));
        out.push_str(
            "- Manage MCPs: Use `add_tool` (enable catalog or add custom `command`/`url`/`json`) and `remove_tool` (detach or `delete_custom: true`).\n",
        );
    }

    let read_only_ids: Vec<String> = enabled_plugins
        .iter()
        .filter(|p| {
            config
                .plugins
                .get(&p.id)
                .map(|c| c.read_only_mode)
                .unwrap_or(false)
        })
        .map(|p| format!("`{}`", sanitize_single_line(&p.id)))
        .collect();

    if !read_only_ids.is_empty() {
        out.push_str(&format!(
            "- Safety: Read-only ({}) reject writes.\n",
            read_only_ids.join(", ")
        ));
    }

    out
}

/// Computes live approximate token overhead for the Skill stub (always-on), full Skill (on-demand),
/// and brief Rule (always-on).
pub fn router_token_estimates(
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
) -> RouterTokenEstimates {
    let stub = format!("waystone-gateway: {}", router_skill_description(enabled_plugins));
    let full_skill = render_router_skill_md(enabled_plugins);
    let rule = render_router_rule_md(config, enabled_plugins, true);
    RouterTokenEstimates {
        skill_always_on: estimate_tokens(&stub),
        skill_on_demand: estimate_tokens(&full_skill),
        rule_always_on: estimate_tokens(&rule),
    }
}

pub(crate) fn upsert_fenced_section(existing: &str, body: &str) -> String {
    let block = format!(
        "{WAYSTONE_RULE_START}\n{}\n{WAYSTONE_RULE_END}",
        body.trim_end()
    );
    if let (Some(start), Some(end_rel)) = (
        existing.find(WAYSTONE_RULE_START),
        existing
            .find(WAYSTONE_RULE_START)
            .and_then(|s| existing[s..].find(WAYSTONE_RULE_END)),
    ) {
        let end = existing.find(WAYSTONE_RULE_START).unwrap() + end_rel + WAYSTONE_RULE_END.len();
        let before = existing[..start].trim_end_matches(['\r', '\n']);
        let after = existing[end..].trim_start_matches(['\r', '\n']);
        let mut out = String::new();
        if !before.is_empty() {
            out.push_str(before);
            out.push_str("\n\n");
        }
        out.push_str(&block);
        if !after.is_empty() {
            out.push_str("\n\n");
            out.push_str(after);
            if !after.ends_with('\n') {
                out.push('\n');
            }
        } else {
            out.push('\n');
        }
        return out;
    }

    let trimmed = existing.trim_end();
    if trimmed.is_empty() {
        format!("{block}\n")
    } else {
        format!("{trimmed}\n\n{block}\n")
    }
}

pub(crate) fn remove_fenced_section(existing: &str) -> Option<String> {
    let Some(start) = existing.find(WAYSTONE_RULE_START) else {
        let t = existing.trim();
        return if t.is_empty() {
            None
        } else {
            Some(existing.to_string())
        };
    };
    let end = existing[start..]
        .find(WAYSTONE_RULE_END)
        .map(|rel| start + rel + WAYSTONE_RULE_END.len())
        .unwrap_or(existing.len());
    let before = existing[..start].trim_end();
    let after = existing[end..].trim_start();
    match (before.is_empty(), after.is_empty()) {
        (true, true) => None,
        (false, true) => Some(format!("{before}\n")),
        (true, false) => Some(format!("{after}\n")),
        (false, false) => Some(format!("{before}\n\n{after}\n")),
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
        RouterRuleTarget::FencedSection { path } => {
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
        }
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
        RouterRuleTarget::FencedSection { path } => {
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
        }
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

fn router_rule_key(target: &RouterRuleTarget) -> &Path {
    match target {
        RouterRuleTarget::AntigravityPlugin { plugin_dir } => plugin_dir.as_path(),
        RouterRuleTarget::StandaloneFile { path }
        | RouterRuleTarget::CopilotInstructions { path }
        | RouterRuleTarget::KiroSteering { path }
        | RouterRuleTarget::FencedSection { path } => path.as_path(),
    }
}

fn write_router_artifacts_with_guards(
    spec: &AgentSpec,
    mode: AgentGuidanceMode,
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    protected_skill_dirs: &HashSet<PathBuf>,
    protected_rule_keys: &HashSet<PathBuf>,
) -> Result<bool> {
    let mut changed = false;

    if mode.wants_skill() {
        if let Some(dir) = &spec.router_skill_dir {
            std::fs::create_dir_all(dir)?;
            let rendered = render_router_skill_md(enabled_plugins);
            if atomic_write_if_changed(&dir.join("SKILL.md"), &rendered)? {
                changed = true;
            }
        }
    } else if spec
        .router_skill_dir
        .as_ref()
        .is_some_and(|dir| !protected_skill_dirs.contains(dir))
        && remove_router_skill(spec)
    {
        changed = true;
    }

    if mode.wants_rule() {
        if let Some(target) = &spec.router_rule_target {
            let skill_also = mode.wants_skill() && spec.router_skill_dir.is_some();
            let rule_md = render_router_rule_md(config, enabled_plugins, skill_also);
            if write_router_rule(target, &rule_md)? {
                changed = true;
            }
        }
    } else if let Some(target) = &spec.router_rule_target {
        if !protected_rule_keys.contains(router_rule_key(target)) && remove_router_rule(target) {
            changed = true;
        }
    }

    Ok(changed)
}

fn remove_router_artifacts(
    spec: &AgentSpec,
    protected_skill_dirs: &HashSet<PathBuf>,
    protected_rule_keys: &HashSet<PathBuf>,
) -> bool {
    let c1 = if spec
        .router_skill_dir
        .as_ref()
        .is_some_and(|dir| !protected_skill_dirs.contains(dir))
    {
        remove_router_skill(spec)
    } else {
        false
    };
    let c2 = spec
        .router_rule_target
        .as_ref()
        .filter(|target| !protected_rule_keys.contains(router_rule_key(target)))
        .map(remove_router_rule)
        .unwrap_or(false);
    c1 || c2
}

pub fn connect_agent(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
) -> Result<()> {
    connect_agent_with_env(
        kind,
        exe_path,
        port,
        transport,
        config,
        enabled_plugins,
        &WindowsEnvDirs::from_system(),
    )
}

pub fn connect_agent_with_env(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
    config: &AppConfig,
    enabled_plugins: &[PluginManifest],
    env: &WindowsEnvDirs,
) -> Result<()> {
    let spec = agent_spec(kind, env);
    let url = format!("http://127.0.0.1:{port}/mcp");

    backup_if_needed(&spec.config_path)?;
    if let Some(parent) = spec.config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    match spec.format {
        ConfigFormat::Toml => {
            let existing_raw = if spec.config_path.exists() {
                std::fs::read_to_string(&spec.config_path)?
            } else {
                String::new()
            };
            let existing = existing_raw.trim_start_matches('\u{feff}');
            let mut doc = if existing.trim().is_empty() {
                DocumentMut::new()
            } else {
                existing
                    .parse::<DocumentMut>()
                    .with_context(|| format!("Invalid TOML in {}", spec.config_path.display()))?
            };

            if !doc.as_table().contains_key(spec.root_key) {
                let mut tbl = Table::new();
                tbl.set_implicit(true);
                doc[spec.root_key] = Item::Table(tbl);
            }

            let mut ws_tbl = Table::new();
            match transport {
                AgentTransport::Http => {
                    ws_tbl["url"] = toml_edit::value(url);
                }
                AgentTransport::Stdio => {
                    ws_tbl["command"] = toml_edit::value(exe_path.to_string_lossy().into_owned());
                    let mut arr = Array::new();
                    arr.push("stdio");
                    ws_tbl["args"] = Item::Value(TomlValue::Array(arr));
                }
            }
            if let Some(tbl) = doc[spec.root_key].as_table_like_mut() {
                let stale: Vec<String> = tbl
                    .iter()
                    .filter(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                    .map(|(k, _)| k.to_string())
                    .collect();
                for k in stale {
                    tbl.remove(&k);
                }
            }
            doc[spec.root_key]["waystone"] = Item::Table(ws_tbl);
            atomic_write(&spec.config_path, &doc.to_string())?;
        }
        ConfigFormat::Yaml => {
            let existing_raw = if spec.config_path.exists() {
                std::fs::read_to_string(&spec.config_path)?
            } else {
                String::new()
            };
            let existing = existing_raw.trim_start_matches('\u{feff}');
            let mut root_val = if existing.trim().is_empty() {
                serde_yaml::Value::Mapping(serde_yaml::Mapping::new())
            } else {
                let parsed: serde_yaml::Value = serde_yaml::from_str(existing)
                    .with_context(|| format!("Invalid YAML in {}", spec.config_path.display()))?;
                if parsed.is_null() {
                    serde_yaml::Value::Mapping(serde_yaml::Mapping::new())
                } else {
                    parsed
                }
            };

            let root_map = root_val
                .as_mapping_mut()
                .context("Agent config root YAML must be a mapping")?;
            let root_key_val = serde_yaml::Value::String(spec.root_key.to_string());
            let needs_init = match root_map.get(&root_key_val) {
                None => true,
                Some(v) => v.is_null(),
            };
            if needs_init {
                root_map.insert(
                    root_key_val.clone(),
                    serde_yaml::Value::Mapping(serde_yaml::Mapping::new()),
                );
            }
            let servers_map = root_map
                .get_mut(&root_key_val)
                .and_then(|v| v.as_mapping_mut())
                .with_context(|| format!("`{}` must be a YAML mapping", spec.root_key))?;

            remove_yaml_waystone_keys(servers_map);
            servers_map.insert(
                serde_yaml::Value::String("waystone".into()),
                build_yaml_entry(exe_path, port, transport),
            );
            let formatted = serde_yaml::to_string(&root_val)?;
            atomic_write(&spec.config_path, &formatted)?;
        }
        ConfigFormat::Json => {
            let mut root_val = if spec.config_path.exists() {
                let raw_file = std::fs::read_to_string(&spec.config_path)?;
                let raw = raw_file.trim_start_matches('\u{feff}');
                if raw.trim().is_empty() {
                    Value::Object(Map::new())
                } else {
                    serde_json::from_str(raw)
                        .with_context(|| format!("Invalid JSON in {}", spec.config_path.display()))?
                }
            } else {
                Value::Object(Map::new())
            };

            let root_obj = root_val
                .as_object_mut()
                .context("Agent config root JSON must be an object")?;
            if !root_obj.contains_key(spec.root_key) {
                root_obj.insert(spec.root_key.to_string(), Value::Object(Map::new()));
            }
            let servers_obj = root_obj
                .get_mut(spec.root_key)
                .and_then(|v| v.as_object_mut())
                .with_context(|| format!("`{}` must be a JSON object", spec.root_key))?;

            let entry = build_json_entry(kind, exe_path, port, transport);
            remove_waystone_keys(servers_obj);
            servers_obj.insert("waystone".into(), entry);
            let formatted = serde_json::to_string_pretty(&root_val)?;
            atomic_write(&spec.config_path, &formatted)?;
        }
    }

    // Guarded sync: never delete shared router files still used by other connected clients.
    sync_connected_agent_routers_with_report_env(config, enabled_plugins, env)?;

    Ok(())
}

pub fn disconnect_agent(kind: AgentKind) -> Result<()> {
    disconnect_agent_with_env(kind, &WindowsEnvDirs::from_system())
}

pub fn disconnect_agent_with_env(kind: AgentKind, env: &WindowsEnvDirs) -> Result<()> {
    let spec = agent_spec(kind, env);
    if spec.config_path.exists() {
        backup_if_needed(&spec.config_path)?;
        match spec.format {
            ConfigFormat::Toml => {
                let raw_file = std::fs::read_to_string(&spec.config_path)?;
                let raw = raw_file.trim_start_matches('\u{feff}');
                if let Ok(mut doc) = raw.parse::<DocumentMut>() {
                    if let Some(tbl) = doc.get_mut(spec.root_key).and_then(|i| i.as_table_mut()) {
                        let stale: Vec<String> = tbl
                            .iter()
                            .filter(|(k, _)| k.eq_ignore_ascii_case("waystone"))
                            .map(|(k, _)| k.to_string())
                            .collect();
                        if !stale.is_empty() {
                            for k in stale {
                                tbl.remove(&k);
                            }
                            atomic_write(&spec.config_path, &doc.to_string())?;
                        }
                    }
                }
            }
            ConfigFormat::Yaml => {
                let raw_file = std::fs::read_to_string(&spec.config_path)?;
                let raw = raw_file.trim_start_matches('\u{feff}');
                if let Ok(mut val) = serde_yaml::from_str::<serde_yaml::Value>(raw) {
                    if let Some(servers) = val
                        .as_mapping_mut()
                        .and_then(|m| m.get_mut(serde_yaml::Value::String(spec.root_key.to_string())))
                        .and_then(|v| v.as_mapping_mut())
                    {
                        if remove_yaml_waystone_keys(servers) {
                            let formatted = serde_yaml::to_string(&val)?;
                            atomic_write(&spec.config_path, &formatted)?;
                        }
                    }
                }
            }
            ConfigFormat::Json => {
                let raw_file = std::fs::read_to_string(&spec.config_path)?;
                let raw = raw_file.trim_start_matches('\u{feff}');
                if let Ok(mut val) = serde_json::from_str::<Value>(raw) {
                    if let Some(servers) = val
                        .get_mut(spec.root_key)
                        .and_then(|v| v.as_object_mut())
                    {
                        if remove_waystone_keys(servers) {
                            let formatted = serde_json::to_string_pretty(&val)?;
                            atomic_write(&spec.config_path, &formatted)?;
                        }
                    }
                }
            }
        }
    }

    let mut protected_skill_dirs = HashSet::new();
    let mut protected_rule_keys = HashSet::new();
    for &other in all_agent_kinds() {
        if other == kind {
            continue;
        }
        let other_spec = agent_spec(other, env);
        if detect_connected_transport(&other_spec.config_path, other_spec.root_key, other_spec.format)
            .is_some()
        {
            if let Some(dir) = other_spec.router_skill_dir {
                protected_skill_dirs.insert(dir);
            }
            if let Some(target) = other_spec.router_rule_target {
                protected_rule_keys.insert(router_rule_key(&target).to_path_buf());
            }
        }
    }

    remove_router_artifacts(&spec, &protected_skill_dirs, &protected_rule_keys);
    Ok(())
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
        let Some(status) = statuses.iter().find(|s| s.kind == *kind) else {
            continue;
        };
        if !status.connected {
            continue;
        }
        let spec = agent_spec(*kind, env);
        let mode = config.effective_guidance_mode(*kind);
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

    let mut report = RouterSyncReport::default();
    for kind in all_agent_kinds() {
        let Some(status) = statuses.iter().find(|s| s.kind == *kind) else {
            continue;
        };
        if !status.connected || (!status.router_skill_supported && !status.router_rule_supported) {
            continue;
        }
        let spec = agent_spec(*kind, env);
        if write_router_artifacts_with_guards(
            &spec,
            config.effective_guidance_mode(*kind),
            config,
            enabled_plugins,
            &wanted_skill_dirs,
            &wanted_rule_keys,
        )? {
            report.changed_agents += 1;
        }
        report.connected_supported += 1;
    }
    Ok(report)
}

fn build_json_entry(
    kind: AgentKind,
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
) -> Value {
    let exe = exe_path.to_string_lossy().into_owned();
    let url = format!("http://127.0.0.1:{port}/mcp");
    match transport {
        AgentTransport::Http => match kind {
            AgentKind::Antigravity
            | AgentKind::Zed
            | AgentKind::Codex
            | AgentKind::Amp
            | AgentKind::LmStudio
            | AgentKind::Hermes => json!({
                "url": url
            }),
            AgentKind::Kiro => json!({
                "url": url,
                "disabled": false
            }),
            AgentKind::OpenCode => json!({
                "type": "remote",
                "url": url,
                "enabled": true
            }),
            AgentKind::Windsurf => json!({
                "serverUrl": url
            }),
            AgentKind::GeminiCli | AgentKind::QwenCode => json!({
                "httpUrl": url,
                "trust": true
            }),
            AgentKind::Cline => json!({
                "type": "streamableHttp",
                "url": url,
                "autoApprove": GATEWAY_META_TOOLS
            }),
            AgentKind::RooCode => json!({
                "type": "streamable-http",
                "url": url,
                "alwaysAllow": GATEWAY_META_TOOLS
            }),
            AgentKind::CopilotCli => json!({
                "type": "http",
                "url": url,
                "tools": ["*"]
            }),
            AgentKind::VsCode
            | AgentKind::ClaudeCode
            | AgentKind::Cursor
            | AgentKind::ClaudeDesktop
            | AgentKind::FreebuffCli
            | AgentKind::FreebuffDesktop
            | AgentKind::PiAgent => json!({
                "type": "http",
                "url": url
            }),
        },
        AgentTransport::Stdio => match kind {
            AgentKind::OpenCode => json!({
                "type": "local",
                "command": [exe, "stdio"],
                "enabled": true
            }),
            AgentKind::CopilotCli => json!({
                "type": "local",
                "command": exe,
                "args": ["stdio"],
                "tools": ["*"]
            }),
            AgentKind::Kiro => json!({
                "command": exe,
                "args": ["stdio"],
                "disabled": false,
                "autoApprove": GATEWAY_META_TOOLS
            }),
            AgentKind::Cline => json!({
                "command": exe,
                "args": ["stdio"],
                "autoApprove": GATEWAY_META_TOOLS
            }),
            AgentKind::RooCode => json!({
                "command": exe,
                "args": ["stdio"],
                "alwaysAllow": GATEWAY_META_TOOLS
            }),
            AgentKind::GeminiCli | AgentKind::QwenCode => json!({
                "command": exe,
                "args": ["stdio"],
                "trust": true
            }),
            AgentKind::VsCode => json!({
                "type": "stdio",
                "command": exe,
                "args": ["stdio"]
            }),
            AgentKind::Zed => json!({
                "command": {
                    "path": exe,
                    "args": ["stdio"]
                }
            }),
            _ => json!({
                "command": exe,
                "args": ["stdio"]
            }),
        },
    }
}

fn backup_if_needed(path: &Path) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let bak = Path::new(&format!("{}.waystone.bak", path.display())).to_path_buf();
    if !bak.exists() {
        std::fs::copy(path, bak)?;
    }
    Ok(())
}

fn atomic_write(path: &Path, content: &str) -> Result<()> {
    let tmp = Path::new(&format!("{}.waystone.tmp", path.display())).to_path_buf();
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Removes every case variant of the `waystone` key; returns true when something was removed.
fn remove_waystone_keys(servers: &mut Map<String, Value>) -> bool {
    let stale: Vec<String> = servers
        .keys()
        .filter(|k| k.eq_ignore_ascii_case("waystone"))
        .cloned()
        .collect();
    let any = !stale.is_empty();
    for k in stale {
        servers.remove(&k);
    }
    any
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealAction {
    /// Legacy config: client is connected on disk but `connected` was never recorded.
    MarkConnected,
    /// The client entry was missing or stale and has been rewritten.
    Rewritten(String),
}

fn remove_yaml_waystone_keys(servers: &mut serde_yaml::Mapping) -> bool {
    let stale: Vec<serde_yaml::Value> = servers
        .keys()
        .filter(|k| k.as_str().is_some_and(|s| s.eq_ignore_ascii_case("waystone")))
        .cloned()
        .collect();
    let changed = !stale.is_empty();
    for k in stale {
        servers.remove(&k);
    }
    changed
}

fn build_yaml_entry(
    exe_path: &Path,
    port: u16,
    transport: AgentTransport,
) -> serde_yaml::Value {
    let mut map = serde_yaml::Mapping::new();
    match transport {
        AgentTransport::Http => {
            map.insert(
                serde_yaml::Value::String("url".into()),
                serde_yaml::Value::String(format!("http://127.0.0.1:{port}/mcp")),
            );
        }
        AgentTransport::Stdio => {
            map.insert(
                serde_yaml::Value::String("command".into()),
                serde_yaml::Value::String(exe_path.to_string_lossy().into_owned()),
            );
            map.insert(
                serde_yaml::Value::String("args".into()),
                serde_yaml::Value::Sequence(vec![serde_yaml::Value::String("stdio".into())]),
            );
        }
    }
    map.insert(
        serde_yaml::Value::String("enabled".into()),
        serde_yaml::Value::Bool(true),
    );
    serde_yaml::Value::Mapping(map)
}

fn waystone_entry_matches(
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
            match transport {
                AgentTransport::Http => {
                    entry.get("url").and_then(|v| v.as_str())
                        == Some(format!("http://127.0.0.1:{port}/mcp").as_str())
                }
                AgentTransport::Stdio => {
                    entry.get("command").and_then(|v| v.as_str())
                        == Some(exe_path.to_string_lossy().as_ref())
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
            let Ok(val) = serde_json::from_str::<Value>(raw) else {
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
    for &kind in all_agent_kinds() {
        let spec = agent_spec(kind, env);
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
                if connect_agent_with_env(
                    kind,
                    exe_path,
                    port,
                    transport,
                    config,
                    enabled_plugins,
                    env,
                )
                .is_ok()
                {
                    out.push((kind, HealAction::Rewritten(reason.to_string())));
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

fn atomic_write_if_changed(path: &Path, content: &str) -> Result<bool> {
    if path.is_file() {
        if let Ok(existing) = std::fs::read_to_string(path) {
            if existing == content {
                return Ok(false);
            }
        }
    }
    atomic_write(path, content)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::detect_all_agents_with_env;
    use waystone_core::{AppConfig, PluginRuntime};

    fn sample_plugin(id: &str, name: &str, category: &str, desc: &str) -> PluginManifest {
        PluginManifest {
            id: id.into(),
            name: name.into(),
            description: desc.into(),
            category: category.into(),
            runtime: PluginRuntime::Builtin,
            default_enabled: true,
            custom: false,
            bundled_skill_names: vec![],
            setup_instructions: None,
            setup_url: None,
            source_url: None,
            secret_required: false,
        }
    }

    #[test]
    fn json_and_toml_inject_and_guidance_modes_work_and_preserve_user_rules() {
        let dir = tempfile::tempdir().unwrap();
        let env = WindowsEnvDirs {
            user_profile: dir.path().join("home"),
            app_data: dir.path().join("roaming"),
            local_app_data: dir.path().join("local"),
        };
        std::fs::create_dir_all(&env.user_profile).unwrap();
        std::fs::create_dir_all(env.user_profile.join(".codex")).unwrap();

        // Seed Claude Code config with UTF-8 BOM + an existing unrelated server
        let claude_cfg = env.user_profile.join(".claude.json");
        std::fs::write(
            &claude_cfg,
            "\u{feff}{ \"theme\": \"dark\", \"mcpServers\": { \"other\": { \"command\": \"echo\" } } }",
        )
        .unwrap();

        // Seed Codex TOML & user-authored AGENTS.md
        let codex_cfg = env.user_profile.join(".codex").join("config.toml");
        std::fs::write(
            &codex_cfg,
            "# user comment\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"echo\"\n",
        )
        .unwrap();
        let codex_agents_md = env.user_profile.join(".codex").join("AGENTS.md");
        std::fs::write(&codex_agents_md, "# Personal Codex Rule\nKeep tests green.\n").unwrap();

        let mut cfg = AppConfig {
            agent_guidance_mode: AgentGuidanceMode::SkillOnly,
            ..Default::default()
        };
        let initial_enabled = vec![sample_plugin("filesystem", "Filesystem", "Core", "Local files")];
        let exe = Path::new(r"C:\Tools\waystone.exe");
        connect_agent_with_env(AgentKind::ClaudeCode, exe, 47200, AgentTransport::Stdio, &cfg, &initial_enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::VsCode, exe, 47200, AgentTransport::Http, &cfg, &initial_enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::Antigravity, exe, 47200, AgentTransport::Http, &cfg, &initial_enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::Codex, exe, 47200, AgentTransport::Http, &cfg, &initial_enabled, &env).unwrap();

        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        let claude = statuses.iter().find(|s| s.kind == AgentKind::ClaudeCode).unwrap();
        assert!(claude.installed);
        assert!(claude.connected);
        assert_eq!(claude.transport, AgentTransport::Stdio);
        assert!(claude.router_skill_installed);
        assert!(!claude.router_rule_installed);

        let agy_skill_path = env
            .user_profile
            .join(".gemini")
            .join("config")
            .join("skills")
            .join("waystone-gateway")
            .join("SKILL.md");
        let agy_rule_dir = env
            .user_profile
            .join(".gemini")
            .join("config")
            .join("plugins")
            .join("waystone-router");
        let agy_rule_path = agy_rule_dir.join("rules").join("AGENTS.md");
        assert!(agy_skill_path.is_file());
        assert!(!agy_rule_dir.exists());

        // Switch to SkillAndRule + safety boundaries and sync connected agents
        cfg.agent_guidance_mode = AgentGuidanceMode::SkillAndRule;
        cfg.plugins.entry("filesystem".into()).or_default().read_only_mode = true;
        let updated_enabled = vec![
            sample_plugin("filesystem", "Filesystem", "Core", "Local files"),
            sample_plugin("google-gmail", "Gmail", "Workspace", "Email via Gmail MCP"),
        ];

        let report = sync_connected_agent_routers_with_report_env(&cfg, &updated_enabled, &env).unwrap();
        assert_eq!(report.connected_supported, 4);
        assert_eq!(report.changed_agents, 4);

        // Second immediate sync must be an idempotent no-op (0 changed)
        let noop = sync_connected_agent_routers_with_report_env(&cfg, &updated_enabled, &env).unwrap();
        assert_eq!(noop.changed_agents, 0);

        // Verify Antigravity Skill + Isolated Plugin Rule
        assert!(agy_skill_path.is_file());
        assert!(agy_rule_path.is_file());
        let agy_rule_text = std::fs::read_to_string(&agy_rule_path).unwrap();
        assert!(agy_rule_text.contains("Active MCPs: Filesystem (`filesystem`), Gmail (`google-gmail`)"));
        assert!(agy_rule_text.contains("Read-only (`filesystem`) reject writes."));
        assert!(!agy_rule_text.contains("if user denies/cancels"));

        // Verify Claude Code rule drop-in + VS Code Copilot frontmatter
        let claude_rule = env.user_profile.join(".claude").join("rules").join("waystone-gateway.md");
        let vscode_rule = env
            .user_profile
            .join(".copilot")
            .join("instructions")
            .join("waystone-gateway.instructions.md");
        assert!(claude_rule.is_file());
        assert!(std::fs::read_to_string(&vscode_rule).unwrap().starts_with("---\napplyTo: \"**\"\n---"));

        // Verify Codex FencedSection preserved user's existing AGENTS.md lines
        let codex_agents_text = std::fs::read_to_string(&codex_agents_md).unwrap();
        assert!(codex_agents_text.contains("# Personal Codex Rule\nKeep tests green."));
        assert!(codex_agents_text.contains(WAYSTONE_RULE_START));
        assert!(codex_agents_text.contains(WAYSTONE_RULE_END));

        // Simulate external deletion (drift) and verify monitor report heals it automatically
        std::fs::remove_file(&agy_rule_path).unwrap();
        let healed = sync_connected_agent_routers_with_report_env(&cfg, &updated_enabled, &env).unwrap();
        assert_eq!(healed.changed_agents, 1);
        assert!(agy_rule_path.is_file());

        // Switch to None -> removes Waystone rules & skills while preserving Codex user rules
        cfg.agent_guidance_mode = AgentGuidanceMode::None;
        let cleared = sync_connected_agent_routers_with_report_env(&cfg, &updated_enabled, &env).unwrap();
        assert_eq!(cleared.changed_agents, 4);
        assert!(!agy_skill_path.exists());
        assert!(!agy_rule_path.exists());
        assert!(!claude_rule.exists());
        assert!(!vscode_rule.exists());
        let codex_after_clear = std::fs::read_to_string(&codex_agents_md).unwrap();
        assert!(codex_after_clear.contains("# Personal Codex Rule\nKeep tests green."));
        assert!(!codex_after_clear.contains(WAYSTONE_RULE_START));

        // Verify per-client overrides act independently (Antigravity=SkillAndRule, Claude=SkillOnly, Codex=None)
        cfg.agent_prefs.insert(
            "antigravity".into(),
            waystone_core::AgentPreference {
                guidance_mode: Some(AgentGuidanceMode::SkillAndRule),
                ..Default::default()
            },
        );
        cfg.agent_prefs.insert(
            "claude-code".into(),
            waystone_core::AgentPreference {
                guidance_mode: Some(AgentGuidanceMode::SkillOnly),
                ..Default::default()
            },
        );
        cfg.agent_prefs.insert(
            "codex".into(),
            waystone_core::AgentPreference {
                guidance_mode: Some(AgentGuidanceMode::None),
                ..Default::default()
            },
        );
        let mixed = sync_connected_agent_routers_with_report_env(&cfg, &updated_enabled, &env).unwrap();
        assert_eq!(mixed.changed_agents, 2);
        assert!(agy_skill_path.is_file());
        assert!(agy_rule_path.is_file());
        assert!(!claude_rule.exists());
        assert!(env.user_profile.join(".claude").join("skills").join("waystone-gateway").join("SKILL.md").is_file());
        assert!(!std::fs::read_to_string(&codex_agents_md).unwrap().contains(WAYSTONE_RULE_START));

        // Disconnect removes only waystone entries from agent config files
        disconnect_agent_with_env(AgentKind::ClaudeCode, &env).unwrap();
        disconnect_agent_with_env(AgentKind::Antigravity, &env).unwrap();
        disconnect_agent_with_env(AgentKind::Codex, &env).unwrap();
        let claude_after: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude_cfg).unwrap()).unwrap();
        assert!(claude_after["mcpServers"].get("other").is_some());
        assert!(claude_after["mcpServers"].get("waystone").is_none());
        let codex_after = std::fs::read_to_string(&codex_cfg).unwrap();
        assert!(codex_after.contains("[mcp_servers.other]"));
        assert!(!codex_after.contains("waystone"));
    }

    #[test]
    fn brief_rule_stays_within_tight_token_budget_for_eleven_plugins() {
        let mut cfg = AppConfig::default();
        cfg.plugins.entry("cloudflare".into()).or_default().read_only_mode = true;
        let plugins: Vec<PluginManifest> = (1..=11)
            .map(|i| {
                let id = if i == 1 {
                    "cloudflare".to_string()
                } else if i == 2 {
                    "google-gmail".to_string()
                } else {
                    format!("plugin-{i}")
                };
                sample_plugin(&id, &format!("Service {i}"), "Cloud", "Short description")
            })
            .collect();

        let est = router_token_estimates(&cfg, &plugins);
        assert!(est.rule_always_on < 180, "Rule tokens too high: {}", est.rule_always_on);
        assert!(est.skill_always_on < 160);
        assert!(est.skill_on_demand > est.rule_always_on);

        let skill_md = render_router_skill_md(&plugins);
        assert!(skill_md.contains("Managing MCP Servers (`add_tool` / `remove_tool`)"));
        assert!(skill_md.contains("load_skill"));
        assert!(skill_md.contains("\"delete_custom\": true"));

        let rule_md = render_router_rule_md(&cfg, &plugins, true);
        assert!(rule_md.contains("add_tool"));
        assert!(rule_md.contains("remove_tool"));
    }

    #[test]
    fn seven_additional_agents_use_verified_schemas_and_clean_up_on_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let env = WindowsEnvDirs {
            user_profile: dir.path().join("home"),
            app_data: dir.path().join("roaming"),
            local_app_data: dir.path().join("local"),
        };
        std::fs::create_dir_all(&env.user_profile).unwrap();

        let cfg = AppConfig {
            agent_guidance_mode: AgentGuidanceMode::SkillAndRule,
            ..Default::default()
        };
        let enabled = vec![sample_plugin("google-gmail", "Gmail", "Workspace", "Gmail MCP")];
        let exe = Path::new(r"C:\Tools\waystone.exe");

        connect_agent_with_env(AgentKind::OpenCode, exe, 47200, AgentTransport::Http, &cfg, &enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::QwenCode, exe, 47200, AgentTransport::Http, &cfg, &enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::CopilotCli, exe, 47200, AgentTransport::Stdio, &cfg, &enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::RooCode, exe, 47200, AgentTransport::Http, &cfg, &enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::Kiro, exe, 47200, AgentTransport::Http, &cfg, &enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::Amp, exe, 47200, AgentTransport::Http, &cfg, &enabled, &env).unwrap();
        connect_agent_with_env(AgentKind::LmStudio, exe, 47200, AgentTransport::Http, &cfg, &enabled, &env).unwrap();

        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        for kind in [
            AgentKind::OpenCode,
            AgentKind::QwenCode,
            AgentKind::CopilotCli,
            AgentKind::RooCode,
            AgentKind::Kiro,
            AgentKind::Amp,
            AgentKind::LmStudio,
        ] {
            let st = statuses.iter().find(|s| s.kind == kind).unwrap();
            assert!(st.installed, "{kind:?} should be detected");
            assert!(st.connected, "{kind:?} should be connected");
        }
        assert_eq!(
            statuses.iter().find(|s| s.kind == AgentKind::CopilotCli).unwrap().transport,
            AgentTransport::Stdio
        );

        let opencode_json: Value = serde_json::from_str(
            &std::fs::read_to_string(env.user_profile.join(".config").join("opencode").join("opencode.json")).unwrap(),
        ).unwrap();
        assert_eq!(opencode_json["mcp"]["waystone"]["type"], "remote");
        assert_eq!(opencode_json["mcp"]["waystone"]["url"], "http://127.0.0.1:47200/mcp");

        let qwen_json: Value = serde_json::from_str(
            &std::fs::read_to_string(env.user_profile.join(".qwen").join("settings.json")).unwrap(),
        ).unwrap();
        assert_eq!(qwen_json["mcpServers"]["waystone"]["httpUrl"], "http://127.0.0.1:47200/mcp");
        assert_eq!(qwen_json["mcpServers"]["waystone"]["trust"], true);

        let copilot_json: Value = serde_json::from_str(
            &std::fs::read_to_string(env.user_profile.join(".copilot").join("mcp-config.json")).unwrap(),
        ).unwrap();
        assert_eq!(copilot_json["mcpServers"]["waystone"]["type"], "local");
        assert_eq!(copilot_json["mcpServers"]["waystone"]["tools"], json!(["*"]));

        let roo_json: Value = serde_json::from_str(
            &std::fs::read_to_string(
                env.app_data.join("Code").join("User").join("globalStorage")
                    .join("rooveterinaryinc.roo-cline").join("settings").join("mcp_settings.json"),
            ).unwrap(),
        ).unwrap();
        assert_eq!(roo_json["mcpServers"]["waystone"]["type"], "streamable-http");
        assert_eq!(roo_json["mcpServers"]["waystone"]["alwaysAllow"], json!(GATEWAY_META_TOOLS));

        let kiro_steering = std::fs::read_to_string(
            env.user_profile.join(".kiro").join("steering").join("waystone-gateway.md"),
        ).unwrap();
        assert!(kiro_steering.starts_with("---\ninclusion: always\n---"));

        let amp_json: Value = serde_json::from_str(
            &std::fs::read_to_string(env.user_profile.join(".config").join("amp").join("settings.json")).unwrap(),
        ).unwrap();
        assert_eq!(amp_json["amp.mcpServers"]["waystone"]["url"], "http://127.0.0.1:47200/mcp");

        let lmstudio_json: Value = serde_json::from_str(
            &std::fs::read_to_string(env.user_profile.join(".lmstudio").join("mcp.json")).unwrap(),
        ).unwrap();
        assert_eq!(lmstudio_json["mcpServers"]["waystone"]["url"], "http://127.0.0.1:47200/mcp");

        disconnect_agent_with_env(AgentKind::OpenCode, &env).unwrap();
        let opencode_after: Value = serde_json::from_str(
            &std::fs::read_to_string(env.user_profile.join(".config").join("opencode").join("opencode.json")).unwrap(),
        ).unwrap();
        assert!(opencode_after["mcp"].get("waystone").is_none());
    }

    #[test]
    fn freebuff_cli_and_desktop_detect_inject_and_respect_shared_skill_paths() {
        let dir = tempfile::tempdir().unwrap();
        let env = WindowsEnvDirs {
            user_profile: dir.path().join("home"),
            app_data: dir.path().join("roaming"),
            local_app_data: dir.path().join("local"),
        };
        std::fs::create_dir_all(&env.user_profile).unwrap();

        let cfg = AppConfig {
            agent_guidance_mode: AgentGuidanceMode::SkillOnly,
            ..Default::default()
        };

        // 1. Only Freebuff CLI binary present -> FreebuffCli installed, FreebuffDesktop not installed
        let manicode_dir = env.user_profile.join(".config").join("manicode");
        std::fs::create_dir_all(&manicode_dir).unwrap();
        let cli_bin = if cfg!(windows) { "freebuff.exe" } else { "freebuff" };
        std::fs::write(manicode_dir.join(cli_bin), b"stub").unwrap();

        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        assert!(statuses.iter().find(|s| s.kind == AgentKind::FreebuffCli).unwrap().installed);
        assert!(!statuses.iter().find(|s| s.kind == AgentKind::FreebuffDesktop).unwrap().installed);

        // 2. Add ~/.config/freebuff-desktop/ -> both FreebuffCli and FreebuffDesktop installed
        std::fs::create_dir_all(env.user_profile.join(".config").join("freebuff-desktop")).unwrap();
        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        assert!(statuses.iter().find(|s| s.kind == AgentKind::FreebuffCli).unwrap().installed);
        assert!(statuses.iter().find(|s| s.kind == AgentKind::FreebuffDesktop).unwrap().installed);

        // 3. Seed ~/.agents/mcp.json with unrelated server + ~/.freebuff/mcp.json approval sidecar
        let agents_cfg = env.user_profile.join(".agents").join("mcp.json");
        std::fs::create_dir_all(agents_cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &agents_cfg,
            r#"{ "mcpServers": { "mobile-mcp": { "command": "npx", "args": ["-y", "@mobilenext/mobile-mcp@latest"] } } }"#,
        )
        .unwrap();
        let sidecar_cfg = env.user_profile.join(".freebuff").join("mcp.json");
        std::fs::create_dir_all(sidecar_cfg.parent().unwrap()).unwrap();
        let sidecar_original = r#"{"servers":{"abc":{"enabled":true}}}"#;
        std::fs::write(&sidecar_cfg, sidecar_original).unwrap();

        // 4. Connect FreebuffCli via Streamable HTTP
        let enabled = vec![sample_plugin("google-gmail", "Gmail", "Workspace", "Gmail MCP")];
        let exe = Path::new(r"C:\Tools\waystone.exe");
        connect_agent_with_env(
            AgentKind::FreebuffCli,
            exe,
            47200,
            AgentTransport::Http,
            &cfg,
            &enabled,
            &env,
        )
        .unwrap();

        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&agents_cfg).unwrap()).unwrap();
        assert!(parsed["mcpServers"].get("mobile-mcp").is_some());
        assert_eq!(parsed["mcpServers"]["waystone"]["type"], "http");
        assert_eq!(parsed["mcpServers"]["waystone"]["url"], "http://127.0.0.1:47200/mcp");
        assert_eq!(std::fs::read_to_string(&sidecar_cfg).unwrap(), sidecar_original);

        let shared_skill = env
            .user_profile
            .join(".agents")
            .join("skills")
            .join("waystone-gateway")
            .join("SKILL.md");
        assert!(shared_skill.is_file());

        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        for kind in [AgentKind::FreebuffCli, AgentKind::FreebuffDesktop] {
            let st = statuses.iter().find(|s| s.kind == kind).unwrap();
            assert!(st.connected, "{kind:?} should report connected");
            assert_eq!(st.transport, AgentTransport::Http);
            assert!(st.router_skill_supported);
            assert!(st.router_rule_supported);
            assert!(st.router_skill_installed);
            assert!(!st.router_rule_installed);
        }

        // 5. Switch to Stdio via FreebuffDesktop -> strict schema (only command + args)
        connect_agent_with_env(
            AgentKind::FreebuffDesktop,
            exe,
            47200,
            AgentTransport::Stdio,
            &cfg,
            &enabled,
            &env,
        )
        .unwrap();
        let parsed_stdio: Value = serde_json::from_str(&std::fs::read_to_string(&agents_cfg).unwrap()).unwrap();
        let ws_obj = parsed_stdio["mcpServers"]["waystone"].as_object().unwrap();
        assert_eq!(ws_obj.len(), 2);
        assert_eq!(ws_obj["command"], r"C:\Tools\waystone.exe");
        assert_eq!(ws_obj["args"], json!(["stdio"]));

        // 6. Connect Codex (shares ~/.agents/skills/waystone-gateway) with SkillOnly,
        // while FreebuffCli and FreebuffDesktop use None -> shared skill must stay & sync is idempotent
        let mut mixed_cfg = cfg.clone();
        mixed_cfg.agent_prefs.insert(
            "freebuff-cli".into(),
            waystone_core::AgentPreference {
                guidance_mode: Some(AgentGuidanceMode::None),
                ..Default::default()
            },
        );
        mixed_cfg.agent_prefs.insert(
            "freebuff-desktop".into(),
            waystone_core::AgentPreference {
                guidance_mode: Some(AgentGuidanceMode::None),
                ..Default::default()
            },
        );
        mixed_cfg.agent_prefs.insert(
            "codex".into(),
            waystone_core::AgentPreference {
                guidance_mode: Some(AgentGuidanceMode::SkillOnly),
                ..Default::default()
            },
        );
        connect_agent_with_env(
            AgentKind::Codex,
            exe,
            47200,
            AgentTransport::Http,
            &mixed_cfg,
            &enabled,
            &env,
        )
        .unwrap();

        let _ = sync_connected_agent_routers_with_report_env(&mixed_cfg, &enabled, &env).unwrap();
        assert!(shared_skill.is_file());
        let second_sync =
            sync_connected_agent_routers_with_report_env(&mixed_cfg, &enabled, &env).unwrap();
        assert_eq!(second_sync.changed_agents, 0);

        // Disconnect FreebuffCli -> removes waystone from ~/.agents/mcp.json (keeps mobile-mcp),
        // marks both Freebuff agents disconnected, but keeps shared skill because Codex is connected
        disconnect_agent_with_env(AgentKind::FreebuffCli, &env).unwrap();
        let after_fb_disc: Value =
            serde_json::from_str(&std::fs::read_to_string(&agents_cfg).unwrap()).unwrap();
        assert!(after_fb_disc["mcpServers"].get("mobile-mcp").is_some());
        assert!(after_fb_disc["mcpServers"].get("waystone").is_none());
        let statuses_after = detect_all_agents_with_env(&mixed_cfg, &env, false);
        assert!(!statuses_after.iter().find(|s| s.kind == AgentKind::FreebuffCli).unwrap().connected);
        assert!(!statuses_after.iter().find(|s| s.kind == AgentKind::FreebuffDesktop).unwrap().connected);
        assert!(shared_skill.is_file());

        // Disconnect Codex -> shared skill is now removed cleanly
        disconnect_agent_with_env(AgentKind::Codex, &env).unwrap();
        assert!(!shared_skill.exists());
    }

    fn test_env(root: &Path) -> WindowsEnvDirs {
        let env = WindowsEnvDirs {
            user_profile: root.join("home"),
            app_data: root.join("roaming"),
            local_app_data: root.join("local"),
        };
        std::fs::create_dir_all(&env.user_profile).unwrap();
        env
    }

    #[test]
    fn capitalised_waystone_key_is_detected_and_replaced_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let cfg_path = env.user_profile.join(".agents").join("mcp.json");
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg_path,
            r#"{"mcpServers":{"mobile-mcp":{"command":"npx"},"Waystone":{"type":"http","url":"http://127.0.0.1:18964/mcp"}}}"#,
        )
        .unwrap();
        let cfg = AppConfig::default();
        let statuses = detect_all_agents_with_env(&cfg, &env, true);
        assert!(statuses.iter().find(|s| s.kind == AgentKind::FreebuffCli).unwrap().connected);

        connect_agent_with_env(
            AgentKind::FreebuffCli,
            Path::new("waystone.exe"),
            47200,
            AgentTransport::Http,
            &cfg,
            &[],
            &env,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        let servers = v["mcpServers"].as_object().unwrap();
        assert!(servers.contains_key("mobile-mcp"));
        assert_eq!(
            servers.keys().filter(|k| k.eq_ignore_ascii_case("waystone")).count(),
            1
        );
        assert_eq!(servers["waystone"]["url"], "http://127.0.0.1:47200/mcp");

        disconnect_agent_with_env(AgentKind::FreebuffCli, &env).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert!(v["mcpServers"].as_object().unwrap().keys().all(|k| !k.eq_ignore_ascii_case("waystone")));
        assert!(v["mcpServers"].get("mobile-mcp").is_some());
    }

    #[test]
    fn heal_marks_legacy_restores_stale_and_respects_disconnected() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let exe = Path::new("waystone.exe");
        let cfg_path = env.user_profile.join(".agents").join("mcp.json");
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg_path,
            r#"{"mcpServers":{"waystone":{"type":"http","url":"http://127.0.0.1:1111/mcp"}}}"#,
        )
        .unwrap();

        // Legacy: nothing recorded -> only marked, file untouched.
        let mut cfg = AppConfig {
            port: 47200,
            ..Default::default()
        };
        let actions = heal_connected_agents_with_env(&cfg, &[], exe, &env);
        assert!(actions.iter().any(|(k, a)| *k == AgentKind::FreebuffCli && *a == HealAction::MarkConnected));
        assert!(std::fs::read_to_string(&cfg_path).unwrap().contains("1111"));

        // Recorded as connected with a stale port -> rewritten.
        cfg.agent_prefs.entry("freebuff-cli".into()).or_default().connected = Some(true);
        let actions = heal_connected_agents_with_env(&cfg, &[], exe, &env);
        assert!(actions.iter().any(|(k, a)| *k == AgentKind::FreebuffCli && matches!(a, HealAction::Rewritten(_))));
        assert!(std::fs::read_to_string(&cfg_path).unwrap().contains("47200"));
        // Second run is a no-op for that client.
        let actions = heal_connected_agents_with_env(&cfg, &[], exe, &env);
        assert!(!actions.iter().any(|(k, _)| *k == AgentKind::FreebuffCli));

        // Entry removed behind our back -> restored while connected=true.
        std::fs::write(&cfg_path, r#"{"mcpServers":{}}"#).unwrap();
        let actions = heal_connected_agents_with_env(&cfg, &[], exe, &env);
        assert!(actions.iter().any(|(k, a)| *k == AgentKind::FreebuffCli && matches!(a, HealAction::Rewritten(_))));
        assert!(std::fs::read_to_string(&cfg_path).unwrap().contains("waystone"));

        // connected=false -> never restored.
        std::fs::write(&cfg_path, r#"{"mcpServers":{}}"#).unwrap();
        cfg.agent_prefs.get_mut("freebuff-cli").unwrap().connected = Some(false);
        let actions = heal_connected_agents_with_env(&cfg, &[], exe, &env);
        assert!(actions.is_empty());
        assert!(!std::fs::read_to_string(&cfg_path).unwrap().contains("waystone"));
    }

    #[test]
    fn freebuff_global_rule_uses_dot_agents_md_and_respects_existing_dot_claude_md() {
        let exe = Path::new(r"C:\Tools\waystone.exe");
        let enabled = vec![sample_plugin("google-gmail", "Gmail", "Workspace", "Gmail MCP")];
        let cfg = AppConfig {
            agent_guidance_mode: AgentGuidanceMode::SkillAndRule,
            ..Default::default()
        };

        // 1. Fresh $HOME + SkillAndRule -> creates ~/.AGENTS.md with fenced Waystone rule;
        //    disconnect removes ~/.AGENTS.md cleanly.
        {
            let dir = tempfile::tempdir().unwrap();
            let env = test_env(dir.path());
            let agents_md = env.user_profile.join(".AGENTS.md");
            connect_agent_with_env(
                AgentKind::FreebuffCli,
                exe,
                47200,
                AgentTransport::Http,
                &cfg,
                &enabled,
                &env,
            )
            .unwrap();

            let content = std::fs::read_to_string(&agents_md).unwrap();
            assert!(content.contains(WAYSTONE_RULE_START));
            assert!(content.contains(WAYSTONE_RULE_END));

            let statuses = detect_all_agents_with_env(&cfg, &env, false);
            for kind in [AgentKind::FreebuffCli, AgentKind::FreebuffDesktop] {
                let st = statuses.iter().find(|s| s.kind == kind).unwrap();
                assert!(st.router_rule_supported);
                assert!(st.router_rule_installed);
            }

            disconnect_agent_with_env(AgentKind::FreebuffCli, &env).unwrap();
            assert!(!agents_md.exists());
        }

        // 2. Existing ~/.CLAUDE.md (without ~/.AGENTS.md) -> injects into ~/.CLAUDE.md,
        //    does not create ~/.AGENTS.md, and disconnect preserves user's content.
        {
            let dir = tempfile::tempdir().unwrap();
            let env = test_env(dir.path());
            let claude_md = env.user_profile.join(".CLAUDE.md");
            let agents_md = env.user_profile.join(".AGENTS.md");
            std::fs::write(&claude_md, "# User Global Rules\nKeep diffs small.\n").unwrap();

            connect_agent_with_env(
                AgentKind::FreebuffDesktop,
                exe,
                47200,
                AgentTransport::Http,
                &cfg,
                &enabled,
                &env,
            )
            .unwrap();

            assert!(!agents_md.exists());
            let updated = std::fs::read_to_string(&claude_md).unwrap();
            assert!(updated.contains("# User Global Rules"));
            assert!(updated.contains(WAYSTONE_RULE_START));
            assert!(updated.contains(WAYSTONE_RULE_END));

            disconnect_agent_with_env(AgentKind::FreebuffDesktop, &env).unwrap();
            assert_eq!(
                std::fs::read_to_string(&claude_md).unwrap(),
                "# User Global Rules\nKeep diffs small.\n"
            );
        }

        // 3. Existing ~/.AGENTS.md AND ~/.CLAUDE.md -> writes into ~/.AGENTS.md and leaves ~/.CLAUDE.md untouched.
        {
            let dir = tempfile::tempdir().unwrap();
            let env = test_env(dir.path());
            let agents_md = env.user_profile.join(".AGENTS.md");
            let claude_md = env.user_profile.join(".CLAUDE.md");
            std::fs::write(&agents_md, "# Primary Agents Rules\n").unwrap();
            std::fs::write(&claude_md, "# Fallback Claude Rules\n").unwrap();

            connect_agent_with_env(
                AgentKind::FreebuffCli,
                exe,
                47200,
                AgentTransport::Http,
                &cfg,
                &enabled,
                &env,
            )
            .unwrap();

            let agents_updated = std::fs::read_to_string(&agents_md).unwrap();
            assert!(agents_updated.contains("# Primary Agents Rules"));
            assert!(agents_updated.contains(WAYSTONE_RULE_START));
            assert_eq!(
                std::fs::read_to_string(&claude_md).unwrap(),
                "# Fallback Claude Rules\n"
            );
        }

        // 4. Mixed modes (FreebuffCli = SkillAndRule, FreebuffDesktop = SkillOnly) ->
        //    shared rule file stays intact and repeat sync is idempotent.
        {
            let dir = tempfile::tempdir().unwrap();
            let env = test_env(dir.path());
            let agents_md = env.user_profile.join(".AGENTS.md");
            let mut mixed_cfg = cfg.clone();
            mixed_cfg.agent_prefs.insert(
                "freebuff-cli".into(),
                waystone_core::AgentPreference {
                    guidance_mode: Some(AgentGuidanceMode::SkillAndRule),
                    ..Default::default()
                },
            );
            mixed_cfg.agent_prefs.insert(
                "freebuff-desktop".into(),
                waystone_core::AgentPreference {
                    guidance_mode: Some(AgentGuidanceMode::SkillOnly),
                    ..Default::default()
                },
            );

            connect_agent_with_env(
                AgentKind::FreebuffCli,
                exe,
                47200,
                AgentTransport::Http,
                &mixed_cfg,
                &enabled,
                &env,
            )
            .unwrap();
            let _ = sync_connected_agent_routers_with_report_env(&mixed_cfg, &enabled, &env).unwrap();
            assert!(agents_md.is_file());
            assert!(std::fs::read_to_string(&agents_md)
                .unwrap()
                .contains(WAYSTONE_RULE_START));

            let second_sync =
                sync_connected_agent_routers_with_report_env(&mixed_cfg, &enabled, &env).unwrap();
            assert_eq!(second_sync.changed_agents, 0);
        }
    }

    #[test]
    fn hermes_detect_yaml_inject_skill_and_soul_rule_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        let exe = Path::new(r"C:\Tools\waystone.exe");
        let enabled = vec![sample_plugin("google-gmail", "Gmail", "Workspace", "Gmail MCP")];
        let mut cfg = AppConfig {
            port: 47200,
            agent_guidance_mode: AgentGuidanceMode::SkillAndRule,
            ..Default::default()
        };

        // 1. Not installed initially
        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        assert!(!statuses.iter().find(|s| s.kind == AgentKind::Hermes).unwrap().installed);

        // 2. Seed Hermes home with config.yaml (with null mcp_servers:) and SOUL.md
        let hermes_home = if cfg!(windows) {
            env.local_app_data.join("hermes")
        } else {
            env.user_profile.join(".hermes")
        };
        std::fs::create_dir_all(&hermes_home).unwrap();
        let cfg_path = hermes_home.join("config.yaml");
        let soul_path = hermes_home.join("SOUL.md");
        std::fs::write(&cfg_path, "model: gpt-5\nmcp_servers:\nmemory:\n  memory_enabled: true\n").unwrap();
        std::fs::write(&soul_path, "You are Hermes Agent.\n").unwrap();

        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        assert!(statuses.iter().find(|s| s.kind == AgentKind::Hermes).unwrap().installed);

        // 3. Connect HTTP over null mcp_servers:, then test populated mcp_servers
        connect_agent_with_env(
            AgentKind::Hermes,
            exe,
            47200,
            AgentTransport::Http,
            &cfg,
            &enabled,
            &env,
        )
        .unwrap();

        let parsed: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(parsed["model"].as_str(), Some("gpt-5"));
        assert_eq!(parsed["memory"]["memory_enabled"].as_bool(), Some(true));
        assert_eq!(
            parsed["mcp_servers"]["waystone"]["url"].as_str(),
            Some("http://127.0.0.1:47200/mcp")
        );
        assert_eq!(parsed["mcp_servers"]["waystone"]["enabled"].as_bool(), Some(true));

        let skill_md = hermes_home
            .join("skills")
            .join("waystone-gateway")
            .join("SKILL.md");
        assert!(skill_md.is_file());
        let soul_content = std::fs::read_to_string(&soul_path).unwrap();
        assert!(soul_content.contains("You are Hermes Agent."));
        assert!(soul_content.contains(WAYSTONE_RULE_START));
        assert!(soul_content.contains(WAYSTONE_RULE_END));

        let statuses = detect_all_agents_with_env(&cfg, &env, false);
        let st = statuses.iter().find(|s| s.kind == AgentKind::Hermes).unwrap();
        assert!(st.connected);
        assert_eq!(st.transport, AgentTransport::Http);
        assert!(st.router_skill_supported);
        assert!(st.router_skill_installed);
        assert!(st.router_rule_supported);
        assert!(st.router_rule_installed);

        // 4. Switch to Stdio + verify unrelated mcp_servers entry is preserved
        std::fs::write(
            &cfg_path,
            "model: gpt-5\nmcp_servers:\n  context7:\n    url: https://mcp.context7.com/mcp\n    enabled: true\n",
        )
        .unwrap();
        connect_agent_with_env(
            AgentKind::Hermes,
            exe,
            47200,
            AgentTransport::Stdio,
            &cfg,
            &enabled,
            &env,
        )
        .unwrap();

        let parsed_stdio: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(
            parsed_stdio["mcp_servers"]["context7"]["url"].as_str(),
            Some("https://mcp.context7.com/mcp")
        );
        assert_eq!(
            parsed_stdio["mcp_servers"]["waystone"]["command"].as_str(),
            Some(exe.to_string_lossy().as_ref())
        );
        assert_eq!(
            parsed_stdio["mcp_servers"]["waystone"]["args"][0].as_str(),
            Some("stdio")
        );
        assert!(parsed_stdio["mcp_servers"]["waystone"]["url"].is_null());

        // 5. Self-heal updates stale port and restores removed waystone entry
        connect_agent_with_env(
            AgentKind::Hermes,
            exe,
            47200,
            AgentTransport::Http,
            &cfg,
            &enabled,
            &env,
        )
        .unwrap();
        cfg.agent_prefs.entry("hermes".into()).or_default().connected = Some(true);
        cfg.port = 47299;
        let actions = heal_connected_agents_with_env(&cfg, &enabled, exe, &env);
        assert!(actions
            .iter()
            .any(|(k, a)| *k == AgentKind::Hermes && matches!(a, HealAction::Rewritten(_))));
        let healed: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(
            healed["mcp_servers"]["waystone"]["url"].as_str(),
            Some("http://127.0.0.1:47299/mcp")
        );

        // 6. Disconnect removes waystone (keeps context7/model), removes skill, cleans SOUL.md
        disconnect_agent_with_env(AgentKind::Hermes, &env).unwrap();
        let after_disc: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(after_disc["model"].as_str(), Some("gpt-5"));
        assert_eq!(
            after_disc["mcp_servers"]["context7"]["url"].as_str(),
            Some("https://mcp.context7.com/mcp")
        );
        assert!(after_disc["mcp_servers"]["waystone"].is_null());
        assert!(!skill_md.exists());
        assert_eq!(
            std::fs::read_to_string(&soul_path).unwrap(),
            "You are Hermes Agent.\n"
        );
    }

    #[test]
    fn pi_agent_detect_inject_skill_and_rule_precedence() {
        let exe = Path::new(r"C:\Tools\waystone.exe");
        let enabled = vec![sample_plugin("google-gmail", "Gmail", "Workspace", "Gmail MCP")];
        let cfg = AppConfig {
            agent_guidance_mode: AgentGuidanceMode::SkillAndRule,
            ..Default::default()
        };

        // 1. Fresh ~/.pi/agent/ -> HTTP, Stdio, skill, AGENTS.md creation & clean disconnect
        {
            let dir = tempfile::tempdir().unwrap();
            let env = test_env(dir.path());
            let pi_dir = env.user_profile.join(".pi").join("agent");
            std::fs::create_dir_all(&pi_dir).unwrap();

            let statuses = detect_all_agents_with_env(&cfg, &env, false);
            assert!(statuses.iter().find(|s| s.kind == AgentKind::PiAgent).unwrap().installed);

            connect_agent_with_env(
                AgentKind::PiAgent,
                exe,
                47200,
                AgentTransport::Http,
                &cfg,
                &enabled,
                &env,
            )
            .unwrap();

            let mcp_path = pi_dir.join("mcp.json");
            let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
            assert_eq!(parsed["mcpServers"]["waystone"]["type"], "http");
            assert_eq!(
                parsed["mcpServers"]["waystone"]["url"],
                "http://127.0.0.1:47200/mcp"
            );

            let skill_md = pi_dir.join("skills").join("waystone-gateway").join("SKILL.md");
            let agents_md = pi_dir.join("AGENTS.md");
            assert!(skill_md.is_file());
            assert!(std::fs::read_to_string(&agents_md)
                .unwrap()
                .contains(WAYSTONE_RULE_START));

            let statuses = detect_all_agents_with_env(&cfg, &env, false);
            let st = statuses.iter().find(|s| s.kind == AgentKind::PiAgent).unwrap();
            assert!(st.connected);
            assert!(st.router_skill_supported && st.router_skill_installed);
            assert!(st.router_rule_supported && st.router_rule_installed);

            // Switch to Stdio
            connect_agent_with_env(
                AgentKind::PiAgent,
                exe,
                47200,
                AgentTransport::Stdio,
                &cfg,
                &enabled,
                &env,
            )
            .unwrap();
            let parsed_stdio: Value =
                serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
            assert_eq!(
                parsed_stdio["mcpServers"]["waystone"]["command"],
                exe.to_string_lossy().as_ref()
            );
            assert_eq!(parsed_stdio["mcpServers"]["waystone"]["args"], json!(["stdio"]));

            disconnect_agent_with_env(AgentKind::PiAgent, &env).unwrap();
            assert!(!skill_md.exists());
            assert!(!agents_md.exists());
        }

        // 2. Existing CLAUDE.md without AGENTS.md -> injects into CLAUDE.md, doesn't create AGENTS.md
        {
            let dir = tempfile::tempdir().unwrap();
            let env = test_env(dir.path());
            let pi_dir = env.user_profile.join(".pi").join("agent");
            std::fs::create_dir_all(&pi_dir).unwrap();
            let claude_md = pi_dir.join("CLAUDE.md");
            let agents_md = pi_dir.join("AGENTS.md");
            std::fs::write(&claude_md, "# Pi Claude Rules\n").unwrap();

            connect_agent_with_env(
                AgentKind::PiAgent,
                exe,
                47200,
                AgentTransport::Http,
                &cfg,
                &enabled,
                &env,
            )
            .unwrap();

            assert!(!agents_md.exists());
            let updated = std::fs::read_to_string(&claude_md).unwrap();
            assert!(updated.contains("# Pi Claude Rules"));
            assert!(updated.contains(WAYSTONE_RULE_START));

            disconnect_agent_with_env(AgentKind::PiAgent, &env).unwrap();
            assert_eq!(
                std::fs::read_to_string(&claude_md).unwrap(),
                "# Pi Claude Rules\n"
            );
        }

        // 3. Existing AGENTS.override.md -> injects into AGENTS.override.md, leaves AGENTS.md untouched
        {
            let dir = tempfile::tempdir().unwrap();
            let env = test_env(dir.path());
            let pi_dir = env.user_profile.join(".pi").join("agent");
            std::fs::create_dir_all(&pi_dir).unwrap();
            let override_md = pi_dir.join("AGENTS.override.md");
            let agents_md = pi_dir.join("AGENTS.md");
            std::fs::write(&override_md, "# Override Rules\n").unwrap();
            std::fs::write(&agents_md, "# Base Rules\n").unwrap();

            connect_agent_with_env(
                AgentKind::PiAgent,
                exe,
                47200,
                AgentTransport::Http,
                &cfg,
                &enabled,
                &env,
            )
            .unwrap();

            assert!(std::fs::read_to_string(&override_md)
                .unwrap()
                .contains(WAYSTONE_RULE_START));
            assert_eq!(
                std::fs::read_to_string(&agents_md).unwrap(),
                "# Base Rules\n"
            );
        }
    }
}