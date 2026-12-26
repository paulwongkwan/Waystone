use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_ROTATING_BACKUPS: usize = 5;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);
static PATH_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

fn normalize_lock_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            if let Ok(canon_parent) = std::fs::canonicalize(parent) {
                return canon_parent.join(name);
            }
        }
        path.to_path_buf()
    })
}

pub(crate) fn with_path_lock<T>(path: &Path, f: impl FnOnce() -> T) -> T {
    let key = normalize_lock_key(path);
    let map_mutex = PATH_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let path_mutex = {
        let mut map = map_mutex.lock().unwrap_or_else(|p| p.into_inner());
        Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
    };
    let _guard = path_mutex.lock().unwrap_or_else(|p| p.into_inner());
    f()
}

fn rotated_backup_prefix(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    format!("{name}.waystone.bak.")
}

fn legacy_backup_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".waystone.bak");
    PathBuf::from(os)
}

/// Lists available backups for `path` from newest to oldest.
pub fn list_agent_backups(path: &Path) -> Vec<PathBuf> {
    let mut rotated: Vec<(String, PathBuf)> = Vec::new();
    let prefix = rotated_backup_prefix(path);
    if let Some(parent) = path.parent() {
        if let Ok(entries) = std::fs::read_dir(parent) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                if let Some(name) = entry.file_name().to_str() {
                    if name.starts_with(&prefix) {
                        rotated.push((name.to_string(), p));
                    }
                }
            }
        }
    }
    rotated.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<PathBuf> = rotated.into_iter().map(|(_, p)| p).collect();
    let legacy = legacy_backup_path(path);
    if legacy.is_file() {
        out.push(legacy);
    }
    out
}

/// Creates a rotating backup (keeping up to 5 newest timestamped backups) and ensures
/// `.waystone.bak` is also populated on first backup for compatibility.
pub(crate) fn backup_if_needed(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let legacy = legacy_backup_path(path);
    if !legacy.exists() {
        let _ = std::fs::copy(path, &legacy);
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let prefix = rotated_backup_prefix(path);
    if let Some(parent) = path.parent() {
        let rotated_path = parent.join(format!("{prefix}{ts:016}-{seq:08}"));
        std::fs::copy(path, &rotated_path).with_context(|| {
            format!(
                "Failed to create backup {} from {}",
                rotated_path.display(),
                path.display()
            )
        })?;

        // Prune older rotating backups beyond MAX_ROTATING_BACKUPS.
        let mut rotated: Vec<(String, PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(parent) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    if let Some(name) = entry.file_name().to_str() {
                        if name.starts_with(&prefix) {
                            rotated.push((name.to_string(), p));
                        }
                    }
                }
            }
        }
        rotated.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, stale) in rotated.into_iter().skip(MAX_ROTATING_BACKUPS) {
            let _ = std::fs::remove_file(stale);
        }
    }
    Ok(())
}

/// Restores the most recent Waystone backup for `path` atomically, returning the backup path used.
pub fn restore_agent_backup(path: &Path) -> Result<PathBuf> {
    with_path_lock(path, || {
        let backups = list_agent_backups(path);
        let latest = backups
            .into_iter()
            .next()
            .with_context(|| format!("No Waystone backups found for {}", path.display()))?;
        let content = std::fs::read_to_string(&latest)
            .with_context(|| format!("Failed to read backup {}", latest.display()))?;
        atomic_write(path, &content)?;
        Ok(latest)
    })
}

pub(crate) fn atomic_write(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let tmp = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{file_name}.waystone-{pid}-{seq}.tmp"));

    #[cfg(unix)]
    let existing_perms = std::fs::metadata(path).ok().map(|m| m.permissions());

    let write_res = (|| -> Result<()> {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        #[cfg(unix)]
        if let Some(perms) = existing_perms {
            let _ = f.set_permissions(perms);
        }
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }

    let mut last_err = None;
    for attempt in 0..4u32 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(err)
                if attempt < 3
                    && (err.kind() == std::io::ErrorKind::PermissionDenied
                        || matches!(err.raw_os_error(), Some(5 | 32 | 33))) =>
            {
                last_err = Some(err);
                std::thread::sleep(Duration::from_millis(25 * u64::from(attempt + 1)));
            }
            Err(err) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(err.into());
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(last_err
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("Failed to rename temp file to {}", path.display())))
}

pub(crate) fn atomic_write_if_changed(path: &Path, content: &str) -> Result<bool> {
    if path.is_file() {
        if let Ok(existing) = std::fs::read_to_string(path) {
            if existing == content {
                return Ok(false);
            }
        }
    }
    atomic_write(path, content)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_backups_zero_pad_sequence_numbers_for_chronological_sort() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("settings.json");
        for i in 0..12 {
            std::fs::write(&cfg, format!("{{\"v\":{i}}}")).unwrap();
            backup_if_needed(&cfg).unwrap();
        }
        let backups = list_agent_backups(&cfg);
        assert!(backups.len() >= 5);
        // Latest rotated backup must be the final version written (v=11), not v=9!
        let latest_content = std::fs::read_to_string(&backups[0]).unwrap();
        assert_eq!(latest_content, "{\"v\":11}");
    }
}
