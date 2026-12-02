pub mod config;
pub mod db;
pub mod models;
pub mod search;
pub mod secrets;

pub use config::{default_allowed_dirs, waystone_data_dir, AgentPreference, AppConfig, PluginUserConfig};
pub use db::Database;
pub use models::*;
pub use search::{rank_documents, SearchCandidate, SearchHit};
pub use secrets::{OAuthTokenBundle, SecretVault};
