pub mod detect;
pub mod inject;

pub use detect::{detect_all_agents, detect_all_agents_with_env, WindowsEnvDirs};
pub use inject::{
    connect_agent, connect_agent_with_env, disconnect_agent, disconnect_agent_with_env,
    estimate_tokens, render_router_rule_md, render_router_skill_md, router_token_estimates,
    sync_connected_agent_routers, sync_connected_agent_routers_report,
    sync_connected_agent_routers_with_env, sync_connected_agent_routers_with_report_env,
    RouterSyncReport, RouterTokenEstimates,
};
