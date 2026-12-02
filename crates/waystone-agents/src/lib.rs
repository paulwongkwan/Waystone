pub mod detect;
pub mod inject;

pub use detect::{detect_all_agents, detect_all_agents_with_env, WindowsEnvDirs};
pub use inject::{connect_agent, connect_agent_with_env, disconnect_agent, disconnect_agent_with_env};
