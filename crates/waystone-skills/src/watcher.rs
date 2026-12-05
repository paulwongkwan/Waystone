use anyhow::{Context, Result};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::Duration;
use waystone_core::{Database, SkillIndexEntry};

use crate::parser::parse_skill_dir;

/// Live handle for dynamically watching/unwatching skill directories at runtime.
pub struct SkillWatcherHandle {
    dirs: Arc<RwLock<Vec<String>>>,
    watcher: Mutex<RecommendedWatcher>,
}

impl SkillWatcherHandle {
    pub fn watch_dir(&self, dir: &str) {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            return;
        }
        {
            let mut list = self.dirs.write().unwrap();
            if !list.iter().any(|d| d.eq_ignore_ascii_case(trimmed)) {
                list.push(trimmed.to_string());
            }
        }
        let p = Path::new(trimmed);
        if p.exists() {
            if let Ok(mut w) = self.watcher.lock() {
                let _ = w.watch(p, RecursiveMode::Recursive);
            }
        }
    }

    pub fn unwatch_dir(&self, dir: &str) {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            return;
        }
        {
            let mut list = self.dirs.write().unwrap();
            list.retain(|d| !d.eq_ignore_ascii_case(trimmed));
        }
        if let Ok(mut w) = self.watcher.lock() {
            let _ = w.unwatch(Path::new(trimmed));
        }
    }
}

/// Removes all indexed skills belonging to a watched directory and bumps catalog freshness.
pub fn remove_watched_directory(db: &Database, dir: &str) -> Result<()> {
    let root = PathBuf::from(dir.trim());
    let source_key = format!("dir:{}", root.to_string_lossy().to_lowercase());
    db.remove_skills_by_source_not_in(&source_key, &[])?;
    db.bump_catalog_revision(None)?;
    Ok(())
}

/// Returns `true` for the auto-generated Waystone router skill directory so it is never
/// indexed as a user-facing entry in the Skills Catalog.
fn is_managed_router_skill_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("waystone-gateway"))
}

fn is_managed_router_skill_entry(entry: &SkillIndexEntry) -> bool {
    entry.qualified_name.eq_ignore_ascii_case("waystone/waystone-gateway")
        || (entry.owner.eq_ignore_ascii_case("waystone")
            && entry.name.eq_ignore_ascii_case("waystone-gateway"))
}

/// Synchronizes all configured local skill directories into SQLite.
pub fn sync_skill_directories(db: &Database, dirs: &[String]) -> Result<usize> {
    let mut total_indexed = 0usize;
    let mut active_sources = 0usize;

    // Purge any previously indexed Waystone-managed router skill row.
    let _ = db.delete_skill("waystone/waystone-gateway");

    for raw_dir in dirs {
        let root = PathBuf::from(raw_dir);
        let source_key = format!("dir:{}", root.to_string_lossy().to_lowercase());
        if !root.exists() || !root.is_dir() {
            db.remove_skills_by_source_not_in(&source_key, &[])?;
            continue;
        }
        active_sources += 1;
        let mut found_qnames = Vec::new();
        let mut parse_failed = false;
        scan_dir_recursive(&root, &root, &source_key, db, &mut found_qnames, &mut parse_failed)?;
        // A transiently unparsable SKILL.md (e.g. mid-save) must not delete indexed rows,
        // otherwise the user's enabled/disabled choice would be lost.
        if !parse_failed {
            db.remove_skills_by_source_not_in(&source_key, &found_qnames)?;
        }
        total_indexed += found_qnames.len();
    }

    db.bump_catalog_revision(Some(active_sources + 1))?;
    Ok(total_indexed)
}

fn scan_dir_recursive(
    root: &Path,
    current: &Path,
    source_key: &str,
    db: &Database,
    found_qnames: &mut Vec<String>,
    parse_failed: &mut bool,
) -> Result<()> {
    if is_managed_router_skill_dir(current) || current.join(".waystone-managed.json").is_file() {
        return Ok(());
    }
    let skill_md = current.join("SKILL.md");
    if skill_md.is_file() {
        let default_owner = current
            .parent()
            .and_then(|p| if p == root { None } else { p.file_name() })
            .and_then(|s| s.to_str())
            .unwrap_or("local");

        match parse_skill_dir(current, default_owner, source_key) {
            Ok(entry) => {
                if !is_managed_router_skill_entry(&entry) {
                    found_qnames.push(entry.qualified_name.clone());
                    // Newly discovered skills start disabled; existing rows keep the user's choice
                    // because `upsert_skill` never overwrites `available`.
                    let mut entry = entry;
                    entry.available = false;
                    db.upsert_skill(&entry)?;
                }
            }
            Err(err) => {
                *parse_failed = true;
                tracing::warn!("Skipping malformed SKILL.md in {}: {err}", current.display());
            }
        }
        return Ok(());
    }

    let Ok(entries) = std::fs::read_dir(current) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !name.starts_with('.')
                && name != "node_modules"
                && name != "target"
                && !is_managed_router_skill_dir(&path)
            {
                scan_dir_recursive(root, &path, source_key, db, found_qnames, parse_failed)?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct ImportedSkillItem {
    #[serde(alias = "qualifiedName")]
    qualified_name: Option<String>,
    name: String,
    owner: Option<String>,
    description: String,
    category: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    version: Option<String>,
    license: Option<String>,
    content: Option<String>,
    #[serde(default, alias = "sourceUrl", alias = "url")]
    source_url: Option<String>,
}

/// Imports an external JSON array (or `{ "skills": [...] }`) catalog into SQLite.
pub fn import_json_catalog(db: &Database, path: &Path) -> Result<usize> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read catalog JSON {}", path.display()))?;
    let val: serde_json::Value = serde_json::from_str(&raw)?;
    let arr = if val.is_array() {
        serde_json::from_value::<Vec<ImportedSkillItem>>(val)?
    } else if let Some(skills_val) = val.get("skills").cloned() {
        serde_json::from_value::<Vec<ImportedSkillItem>>(skills_val)?
    } else {
        anyhow::bail!("Catalog JSON must be an array or an object with a `skills` array");
    };

    let source_name = format!(
        "import:{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("catalog.json")
    );
    let mut count = 0usize;
    for item in arr {
        let owner = item
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("community")
            .to_string();
        let qname = item
            .qualified_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("{owner}/{}", item.name));

        let entry = SkillIndexEntry {
            qualified_name: qname,
            name: item.name,
            owner,
            description: item.description,
            category: item.category.filter(|c| !c.trim().is_empty()),
            tags: item.tags,
            version: item.version,
            license: item.license,
            plugin_id: None,
            source: source_name.clone(),
            source_url: item.source_url.filter(|u| !u.trim().is_empty()),
            etag: None,
            skill_path: None,
            inline_content: item.content,
            available: true,
            files: Vec::new(),
        };
        db.upsert_skill(&entry)?;
        count += 1;
    }

    db.bump_catalog_revision(None)?;
    Ok(count)
}

/// Starts a low-overhead filesystem watcher thread that re-syncs watched skill directories on changes
/// and returns a live handle to add or remove watched directories without restarting.
pub fn start_skill_watcher(db: Database, dirs: Vec<String>) -> Option<Arc<SkillWatcherHandle>> {
    start_skill_watcher_with_callback(db, dirs, None)
}

/// Like [`start_skill_watcher`], but runs `on_synced` after every resync so callers can re-apply
/// persisted user choices (skill overrides) and refresh their UI.
pub fn start_skill_watcher_with_callback(
    db: Database,
    dirs: Vec<String>,
    on_synced: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Option<Arc<SkillWatcherHandle>> {
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher = notify::recommended_watcher(tx).ok()?;

    let dirs_state = Arc::new(RwLock::new(Vec::<String>::new()));
    for d in &dirs {
        let trimmed = d.trim();
        if trimmed.is_empty() {
            continue;
        }
        {
            let mut list = dirs_state.write().unwrap();
            if !list.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
                list.push(trimmed.to_string());
            }
        }
        let p = Path::new(trimmed);
        if p.exists() {
            let _ = watcher.watch(p, RecursiveMode::Recursive);
        }
    }

    let dirs_bg = Arc::clone(&dirs_state);
    std::thread::Builder::new()
        .name("waystone-skill-watcher".into())
        .spawn(move || {
            loop {
                match rx.recv() {
                    Ok(Ok(_ev)) => {
                        // Debounce rapid bursts of file events.
                        while rx.recv_timeout(Duration::from_millis(350)).is_ok() {}
                        let snapshot = dirs_bg.read().unwrap().clone();
                        if let Err(err) = sync_skill_directories(&db, &snapshot) {
                            tracing::warn!("Skill resync error: {err}");
                        }
                        if let Some(cb) = &on_synced {
                            cb();
                        }
                    }
                    Ok(Err(err)) => {
                        tracing::warn!("File watcher error: {err}");
                    }
                    Err(_) => break,
                }
            }
        })
        .ok()?;

    Some(Arc::new(SkillWatcherHandle {
        dirs: dirs_state,
        watcher: Mutex::new(watcher),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_skill_directories_excludes_managed_router_skill_and_purges_existing_row() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let cat = crate::catalog::SkillCatalog::new(db.clone());

        let watched = dir.path().join("skills");
        let router_dir = watched.join("waystone-gateway");
        let user_dir = watched.join("custom-helper");
        std::fs::create_dir_all(&router_dir).unwrap();
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(
            router_dir.join("SKILL.md"),
            "---\nname: waystone-gateway\nqualifiedName: waystone/waystone-gateway\nowner: waystone\ndescription: router\n---\n# Router\n",
        )
        .unwrap();
        std::fs::write(
            user_dir.join("SKILL.md"),
            "---\nname: custom-helper\nowner: user\ndescription: helper\n---\n# Helper\n",
        )
        .unwrap();

        let projected_copy = watched.join("projected-copy");
        std::fs::create_dir_all(&projected_copy).unwrap();
        std::fs::write(projected_copy.join(".waystone-managed.json"), "{}").unwrap();
        std::fs::write(
            projected_copy.join("SKILL.md"),
            "---\nname: custom-helper\nowner: user\ndescription: duplicate\n---\n# Duplicate\n",
        )
        .unwrap();

        // Seed a stale `waystone/waystone-gateway` row as if indexed by an older version
        db.upsert_skill(&SkillIndexEntry {
            qualified_name: "waystone/waystone-gateway".into(),
            name: "waystone-gateway".into(),
            owner: "waystone".into(),
            description: "router".into(),
            category: Some("gateway".into()),
            tags: vec![],
            version: None,
            license: None,
            plugin_id: None,
            source: "dir:stale".into(),
            source_url: None,
            etag: None,
            skill_path: None,
            inline_content: None,
            available: true,
            files: vec![],
        })
        .unwrap();

        let count = sync_skill_directories(&db, &[watched.to_string_lossy().into_owned()]).unwrap();
        assert_eq!(count, 1);
        assert!(cat
            .get_skill("waystone/waystone-gateway", false, false)
            .unwrap()
            .is_none());
        assert!(cat
            .get_skill("user/custom-helper", false, false)
            .unwrap()
            .is_some());
    }

    #[test]
    fn resync_watched_directory_preserves_disabled_state_on_edit() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let cat = crate::catalog::SkillCatalog::new(db.clone());

        let watched = dir.path().join("skills");
        let skill_dir = watched.join("local-tool");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: local-tool\nowner: user\ndescription: v1\n---\n# V1\n",
        )
        .unwrap();

        assert_eq!(
            sync_skill_directories(&db, &[watched.to_string_lossy().into_owned()]).unwrap(),
            1
        );
        assert!(db.set_skill_available("user/local-tool", false).unwrap());

        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: local-tool\nowner: user\ndescription: v2 updated\n---\n# V2\n",
        )
        .unwrap();
        assert_eq!(
            sync_skill_directories(&db, &[watched.to_string_lossy().into_owned()]).unwrap(),
            1
        );

        let updated = cat
            .get_skill("user/local-tool", false, false)
            .unwrap()
            .unwrap();
        assert!(!updated.available);
        assert_eq!(updated.description, "v2 updated");
    }
}
