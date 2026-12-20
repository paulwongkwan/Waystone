pub mod detect;
pub mod inject;
pub mod jsonc;
pub mod registry;
pub mod yaml_patch;

pub use detect::{detect_all_agents, detect_all_agents_with_env, WindowsEnvDirs};
pub use inject::{
    connect_agent, connect_agent_with_env, disconnect_agent, disconnect_agent_with_config,
    disconnect_agent_with_config_env, disconnect_agent_with_env, estimate_tokens,
    heal_connected_agents, heal_connected_agents_with_env, list_agent_backups,
    render_router_rule_md, render_router_skill_md, restore_agent_backup, router_token_estimates,
    sync_connected_agent_routers, sync_connected_agent_routers_report,
    sync_connected_agent_routers_with_env, sync_connected_agent_routers_with_report_env,
    HealAction, RouterSyncReport, RouterTokenEstimates,
};
