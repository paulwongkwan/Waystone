pub mod builtins;
pub mod catalog;
pub mod gateway;
pub mod job;
pub mod oauth;
pub mod protocol;
pub mod transport;

pub use catalog::{default_plugins, sync_bundled_plugin_skills};
pub use gateway::{McpGateway, PluginAuthRequirement, PluginRuntimeState};
pub use oauth::{
    detect_chrome_path, launch_in_chrome, parse_google_oauth_client_json, OAuthManager,
};
