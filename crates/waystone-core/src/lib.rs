pub mod config;
pub mod db;
pub mod models;
pub mod search;
pub mod secrets;

pub const WAYSTONE_RELEASE_VERSION: &str = "0.1.0-beta.26";

pub use config::{
    custom_data_dir_override, default_appdata_dir, home_dir, is_zh_hk, rename_with_retry,
    set_custom_data_dir, take_last_load_error, unique_tmp_path, waystone_data_dir,
    AgentPreference, AppConfig, PluginUserConfig, WorkspaceProfile,
};
pub use db::{Database, SkillProjectionRecord};
pub use models::*;
pub use search::{rank_documents, SearchCandidate, SearchHit, SearchIndex};
pub use secrets::{zeroize_bytes, OAuthTokenBundle, SecretVault};
