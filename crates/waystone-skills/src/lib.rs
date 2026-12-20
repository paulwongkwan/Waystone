pub mod catalog;
pub mod links;
pub mod parser;
pub mod project;
pub mod security;
pub mod watcher;

pub use catalog::{
    BatchMetadataItem, BatchMetadataResponse, FacetCount, OwnerSummary, SkillCatalog,
    SkillFacetsResponse, SkillFilter, SkillListQuery, SkillListResponse, SkillOwnersResponse,
    SkillResolution, SkillStatsResponse, SortBy, SortOrder, TopSkillStat, ValidationError,
};
pub use links::{
    add_or_sync_skill_link, add_or_sync_skill_link_with_progress,
    add_or_sync_skill_link_with_token, normalize_github_url, update_all_linked_skills,
    update_all_linked_skills_with_progress, update_all_linked_skills_with_token,
    update_single_skill, update_single_skill_with_token, BulkUpdateReport, SkillLinkTarget,
    SkillSyncReport, SkillUpdateProgress, SkillUpdateResult,
};
pub use parser::{lint_skill_markdown, parse_skill_dir, parse_skill_markdown};
pub use project::{
    project_skill_to_all_targets, project_skill_to_target, sync_all_active_skill_projections,
    unproject_all_for_skill, unproject_skill_from_target, ProjectionTarget,
};
pub use watcher::{
    import_json_catalog, remove_watched_directory, start_skill_watcher, start_skill_watcher_with_callback, sync_skill_directories,
    SkillWatcherHandle,
};
