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

/// Synchronizes all configured local skill directories into SQLite.
pub fn sync_skill_directories(db: &Database, dirs: &[String]) -> Result<usize> {
    let mut total_indexed = 0usize;
    let mut active_sources = 0usize;

    for raw_dir in dirs {
        let root = PathBuf::from(raw_dir);
        let source_key = format!("dir:{}", root.to_string_lossy().to_lowercase());
        if !root.exists() || !root.is_dir() {
            db.remove_skills_by_source_not_in(&source_key, &[])?;
            continue;
        }
        active_sources += 1;
        let mut found_qnames = Vec::new();
        scan_dir_recursive(&root, &root, &source_key, db, &mut found_qnames)?;
        db.remove_skills_by_source_not_in(&source_key, &found_qnames)?;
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
) -> Result<()> {
    let skill_md = current.join("SKILL.md");
    if skill_md.is_file() {
        let default_owner = current
            .parent()
            .and_then(|p| if p == root { None } else { p.file_name() })
            .and_then(|s| s.to_str())
            .unwrap_or("local");

        match parse_skill_dir(current, default_owner, source_key) {
            Ok(entry) => {
                found_qnames.push(entry.qualified_name.clone());
                db.upsert_skill(&entry)?;
            }
            Err(err) => {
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
            if !name.starts_with('.') && name != "node_modules" && name != "target" {
                scan_dir_recursive(root, &path, source_key, db, found_qnames)?;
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
