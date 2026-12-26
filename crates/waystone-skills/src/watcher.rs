use anyhow::{Context, Result};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::Duration;
use waystone_core::{Database, SkillIndexEntry};

use crate::parser::parse_skill_dir;

fn dir_source_key(dir: &str) -> String {
    let root = PathBuf::from(dir.trim());
    let lossy = root.to_string_lossy();
    if cfg!(any(windows, target_os = "macos")) {
        format!("dir:{}", lossy.to_lowercase())
    } else {
        format!("dir:{lossy}")
    }
}

fn dir_eq(a: &str, b: &str) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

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
            let mut list = self.dirs.write().unwrap_or_else(|e| e.into_inner());
            if !list.iter().any(|d| dir_eq(d, trimmed)) {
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
            let mut list = self.dirs.write().unwrap_or_else(|e| e.into_inner());
            list.retain(|d| !dir_eq(d, trimmed));
        }
        if let Ok(mut w) = self.watcher.lock() {
            let _ = w.unwatch(Path::new(trimmed));
        }
    }
}

/// Removes all indexed skills belonging to a watched directory and bumps catalog freshness.
pub fn remove_watched_directory(db: &Database, dir: &str) -> Result<()> {
    let source_key = dir_source_key(dir);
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
        let trimmed = raw_dir.trim();
        if trimmed.is_empty() {
            continue;
        }
        let root = PathBuf::from(trimmed);
        let source_key = dir_source_key(trimmed);
        if !root.exists() || !root.is_dir() {
            db.remove_skills_by_source_not_in(&source_key, &[])?;
            continue;
        }
        active_sources += 1;
        let mut found_qnames = Vec::new();
        let mut parse_failed = false;
        let mut visited_dirs = HashSet::new();
        scan_dir_recursive(
            &root,
            &root,
            &source_key,
            db,
            &mut found_qnames,
            &mut parse_failed,
            &mut visited_dirs,
            0,
        )?;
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

#[allow(clippy::too_many_arguments)]
fn scan_dir_recursive(
    root: &Path,
    current: &Path,
    source_key: &str,
    db: &Database,
    found_qnames: &mut Vec<String>,
    parse_failed: &mut bool,
    visited_dirs: &mut HashSet<PathBuf>,
    depth: usize,
) -> Result<()> {
    const MAX_SCAN_DEPTH: usize = 16;
    if depth > MAX_SCAN_DEPTH {
        return Ok(());
    }
    if let Ok(canon) = std::fs::canonicalize(current) {
        if !visited_dirs.insert(canon) {
            return Ok(());
        }
    }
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
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !name.starts_with('.')
            && name != "node_modules"
            && name != "target"
            && !is_managed_router_skill_dir(&path)
        {
            scan_dir_recursive(
                root,
                &path,
                source_key,
                db,
                found_qnames,
                parse_failed,
                visited_dirs,
                depth + 1,
            )?;
        }
    }
    Ok(())
}

/// Imports an external JSON array (or `{ "skills": [...] }`) catalog into SQLite.
pub fn import_json_catalog(db: &Database, path: &Path) -> Result<usize> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read catalog JSON {}", path.display()))?;
    let source_name = format!(
        "import:{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("catalog.json")
    );
    let synced = crate::links::import_json_catalog_str(db, &raw, &source_name)?;
    db.bump_catalog_revision(None)?;
    Ok(synced.len())
}

/// Starts a low-overhead filesystem watcher thread that re-syncs watched skill directories on changes
/// and returns a live handle to add or remove watched directories without restarting.
pub fn start_skill_watcher(db: Database, dirs: Vec<String>) -> Option<Arc<SkillWatcherHandle>> {
    start_skill_watcher_with_callback(db, dirs, None)
}

fn strip_watched_root(path: &Path, watched_roots: &[String]) -> PathBuf {
    for raw in watched_roots {
        let root = Path::new(raw.trim());
        if let Ok(rel) = path.strip_prefix(root) {
            return rel.to_path_buf();
        }
        if cfg!(any(windows, target_os = "macos")) {
            let p_comps: Vec<_> = path.components().collect();
            let r_comps: Vec<_> = root.components().collect();
            if !r_comps.is_empty()
                && p_comps.len() >= r_comps.len()
                && p_comps
                    .iter()
                    .zip(r_comps.iter())
                    .all(|(a, b)| a.as_os_str().eq_ignore_ascii_case(b.as_os_str()))
            {
                return p_comps[r_comps.len()..].iter().collect();
            }
        }
    }
    path.to_path_buf()
}

fn is_event_ignored(paths: &[PathBuf], watched_roots: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    paths.iter().all(|p| {
        let rel = strip_watched_root(p, watched_roots);
        rel.components().any(|c| {
            let s = c.as_os_str().to_string_lossy();
            matches!(
                s.as_ref(),
                ".git"
                    | "node_modules"
                    | "target"
                    | "dist"
                    | "build"
                    | "__pycache__"
                    | "venv"
                    | "vendor"
                    | ".waystone-managed.json"
                    | "waystone-gateway"
            )
        })
    })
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
            let mut list = dirs_state.write().unwrap_or_else(|e| e.into_inner());
            if !list.iter().any(|x| dir_eq(x, trimmed)) {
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
                    Ok(Ok(ev)) => {
                        if matches!(ev.kind, notify::EventKind::Access(_)) {
                            continue;
                        }
                        let roots_snapshot = dirs_bg.read().unwrap_or_else(|e| e.into_inner()).clone();
                        if is_event_ignored(&ev.paths, &roots_snapshot) {
                            continue;
                        }
                        // Debounce rapid bursts of file events, capped at 2s total wait.
                        let debounce_deadline = std::time::Instant::now() + Duration::from_secs(2);
                        while std::time::Instant::now() < debounce_deadline {
                            if rx.recv_timeout(Duration::from_millis(350)).is_err() {
                                break;
                            }
                        }
                        let snapshot = dirs_bg.read().unwrap_or_else(|e| e.into_inner()).clone();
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
            requires_plugins: vec![],
            requires_tools: vec![],
            homepage_url: None,
            pinned_commit: None,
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

    #[test]
    fn is_event_ignored_strips_watched_root_prefix_before_checking_components() {
        let root = PathBuf::from("work").join("build").join("skills");
        let watched = vec![root.to_string_lossy().into_owned()];
        // Ancestor `build` component is outside watched root -> must NOT be ignored!
        assert!(!is_event_ignored(
            &[root.join("my-skill").join("SKILL.md")],
            &watched
        ));
        // `build` component INSIDE watched root -> SHOULD be ignored!
        assert!(is_event_ignored(
            &[root.join("my-skill").join("build").join("out.txt")],
            &watched
        ));
    }

    #[test]
    fn sync_skill_directories_trims_whitespace_and_caps_deep_nesting() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let watched = dir.path().join("skills");
        let shallow = watched.join("ok-skill");
        std::fs::create_dir_all(&shallow).unwrap();
        std::fs::write(
            shallow.join("SKILL.md"),
            "---\nname: ok-skill\nowner: u\ndescription: ok\n---\n# ok\n",
        )
        .unwrap();

        // Build 20 levels deep (> MAX_SCAN_DEPTH 16)
        let mut deep = watched.clone();
        for i in 0..20 {
            deep = deep.join(format!("d{i}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(
            deep.join("SKILL.md"),
            "---\nname: too-deep\nowner: u\ndescription: deep\n---\n# deep\n",
        )
        .unwrap();

        let padded = format!("  {}  ", watched.to_string_lossy());
        let count = sync_skill_directories(&db, &[padded]).unwrap();
        assert_eq!(count, 1);
    }
}
