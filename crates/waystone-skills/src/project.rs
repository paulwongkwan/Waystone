use anyhow::{Context, Result};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use waystone_core::{Database, SkillProjectionRecord};

use crate::catalog::SkillCatalog;

const MARKER_FILE: &str = ".waystone-managed.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionTarget {
    ClaudeCode,
    Antigravity,
    Agents,
    Cursor,
    GeminiCli,
    OpenCode,
    QwenCode,
    CopilotCli,
    RooCode,
    Kiro,
    Hermes,
    PiAgent,
    Amp,
}

fn hermes_home_dir() -> PathBuf {
    let home = waystone_core::home_dir().unwrap_or_else(|| PathBuf::from("."));
    #[cfg(windows)]
    {
        let primary = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"))
            .join("hermes");
        let fallback = home.join(".hermes");
        if !primary.exists() && fallback.exists() {
            fallback
        } else {
            primary
        }
    }
    #[cfg(not(windows))]
    {
        home.join(".hermes")
    }
}

impl ProjectionTarget {
    pub fn all() -> &'static [ProjectionTarget] {
        &[
            Self::ClaudeCode,
            Self::Antigravity,
            Self::Agents,
            Self::Cursor,
            Self::GeminiCli,
            Self::OpenCode,
            Self::QwenCode,
            Self::CopilotCli,
            Self::RooCode,
            Self::Kiro,
            Self::Hermes,
            Self::PiAgent,
            Self::Amp,
        ]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Antigravity => "antigravity",
            Self::Agents => "agents",
            Self::Cursor => "cursor",
            Self::GeminiCli => "gemini-cli",
            Self::OpenCode => "opencode",
            Self::QwenCode => "qwen-code",
            Self::CopilotCli => "copilot-cli",
            Self::RooCode => "roo-code",
            Self::Kiro => "kiro",
            Self::Hermes => "hermes",
            Self::PiAgent => "pi-agent",
            Self::Amp => "amp",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity",
            Self::Agents => ".agents",
            Self::Cursor => "Cursor",
            Self::GeminiCli => "Gemini CLI",
            Self::OpenCode => "OpenCode",
            Self::QwenCode => "Qwen Code",
            Self::CopilotCli => "Copilot CLI",
            Self::RooCode => "Roo Code",
            Self::Kiro => "Kiro",
            Self::Hermes => "Hermes",
            Self::PiAgent => "Pi Agent",
            Self::Amp => "Amp",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude-code" | "claude" => Some(Self::ClaudeCode),
            "antigravity" => Some(Self::Antigravity),
            "agents" | ".agents" => Some(Self::Agents),
            "cursor" => Some(Self::Cursor),
            "gemini-cli" | "gemini" => Some(Self::GeminiCli),
            "opencode" => Some(Self::OpenCode),
            "qwen-code" | "qwen" => Some(Self::QwenCode),
            "copilot-cli" | "copilot" => Some(Self::CopilotCli),
            "roo-code" | "roo" => Some(Self::RooCode),
            "kiro" => Some(Self::Kiro),
            "hermes" | "hermes-agent" => Some(Self::Hermes),
            "pi-agent" | "pi" => Some(Self::PiAgent),
            "amp" => Some(Self::Amp),
            _ => None,
        }
    }

    pub fn default_base_dir(self) -> PathBuf {
        let home = waystone_core::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let xdg_cfg = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        match self {
            Self::ClaudeCode => home.join(".claude").join("skills"),
            Self::Antigravity => home.join(".gemini").join("config").join("skills"),
            Self::Agents => home.join(".agents").join("skills"),
            Self::Cursor => home.join(".cursor").join("skills"),
            Self::GeminiCli => home.join(".gemini").join("skills"),
            Self::OpenCode => xdg_cfg.join("opencode").join("skills"),
            Self::QwenCode => home.join(".qwen").join("skills"),
            Self::CopilotCli => home.join(".copilot").join("skills"),
            Self::RooCode => home.join(".roo").join("skills"),
            Self::Kiro => home.join(".kiro").join("skills"),
            Self::Hermes => hermes_home_dir().join("skills"),
            Self::PiAgent => home.join(".pi").join("agent").join("skills"),
            Self::Amp => xdg_cfg.join("amp").join("skills"),
        }
    }

    /// Only auto-project into agents whose local config directory is already present,
    /// avoiding phantom dot-directories for uninstalled tools.
    pub fn is_agent_present(self) -> bool {
        let home = waystone_core::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let xdg_cfg = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        match self {
            Self::ClaudeCode => home.join(".claude").is_dir(),
            Self::Antigravity => home.join(".gemini").join("config").is_dir(),
            Self::Agents => home.join(".agents").is_dir(),
            Self::Cursor => home.join(".cursor").is_dir(),
            Self::GeminiCli => home.join(".gemini").join("settings.json").is_file(),
            Self::OpenCode => xdg_cfg.join("opencode").is_dir(),
            Self::QwenCode => home.join(".qwen").is_dir(),
            Self::CopilotCli => home.join(".copilot").is_dir(),
            Self::RooCode => home.join(".roo").is_dir(),
            Self::Kiro => home.join(".kiro").is_dir(),
            Self::Hermes => hermes_home_dir().is_dir(),
            Self::PiAgent => home.join(".pi").join("agent").is_dir(),
            Self::Amp => xdg_cfg.join("amp").is_dir(),
        }
    }
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment).trim_end();
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn sanitize_skill_dir_name(qualified_name: &str) -> String {
    const MAX_DIR_LEN: usize = 64;
    let raw = qualified_name
        .rsplit('/')
        .next()
        .unwrap_or(qualified_name)
        .trim();
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim();
    let mut base = if trimmed.is_empty() {
        "skill".to_string()
    } else {
        trimmed.to_string()
    };
    if is_windows_reserved_name(&base) {
        base = format!("skill-{base}");
    }
    if base.len() > MAX_DIR_LEN {
        let mut h = Sha256::new();
        h.update(qualified_name.as_bytes());
        let hash = format!("{:x}", h.finalize());
        let prefix = base[..MAX_DIR_LEN - 9].trim_end_matches('.');
        base = format!("{prefix}-{}", &hash[..8]);
    }
    base
}

enum DestDirState {
    Free,
    OwnedBySelf,
    OwnedByOther,
}

fn inspect_projection_dest(dest_dir: &Path, expected_qname: &str) -> Result<DestDirState> {
    let meta = match std::fs::symlink_metadata(dest_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(DestDirState::Free),
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() {
        anyhow::bail!("Refusing to project into symlink `{}`", dest_dir.display());
    }
    if !meta.is_dir() {
        anyhow::bail!(
            "Refusing to overwrite non-directory path `{}`",
            dest_dir.display()
        );
    }
    let marker_path = dest_dir.join(MARKER_FILE);
    let marker_meta = match std::fs::symlink_metadata(&marker_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!(
                "Refusing to overwrite unmanaged skill directory `{}`",
                dest_dir.display()
            );
        }
        Err(e) => return Err(e.into()),
    };
    if marker_meta.file_type().is_symlink() || !marker_meta.is_file() {
        anyhow::bail!(
            "Refusing to overwrite unmanaged skill directory `{}`",
            dest_dir.display()
        );
    }
    let marker_owner = std::fs::read_to_string(&marker_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| {
            v.get("qualifiedName")
                .and_then(|q| q.as_str())
                .map(ToString::to_string)
        });
    match marker_owner {
        Some(qn) if qn == expected_qname => Ok(DestDirState::OwnedBySelf),
        Some(_) => Ok(DestDirState::OwnedByOther),
        None => anyhow::bail!(
            "Refusing to overwrite unmanaged skill directory with invalid marker `{}`",
            dest_dir.display()
        ),
    }
}

/// Projects an active skill (`SKILL.md` and supporting files) to the target AI client's skills directory.
pub fn project_skill_to_target(
    db: &Database,
    catalog: &SkillCatalog,
    qualified_name: &str,
    target: ProjectionTarget,
) -> Result<SkillProjectionRecord> {
    project_skill_to_dir(db, catalog, qualified_name, target, &target.default_base_dir())
}

pub fn project_skill_to_dir(
    db: &Database,
    catalog: &SkillCatalog,
    qualified_name: &str,
    target: ProjectionTarget,
    base_dir: &Path,
) -> Result<SkillProjectionRecord> {
    let detail = catalog
        .get_skill(qualified_name, true, false)?
        .with_context(|| format!("Skill `{qualified_name}` not found"))?;
    let content = detail
        .content
        .as_deref()
        .context("Skill content unavailable for projection")?;

    let dir_name = sanitize_skill_dir_name(&detail.qualified_name);
    let mut dest_dir = base_dir.join(&dir_name);
    let mut marker_path = dest_dir.join(MARKER_FILE);
    if matches!(
        inspect_projection_dest(&dest_dir, &detail.qualified_name)?,
        DestDirState::OwnedByOther
    ) {
        let disambig = sanitize_skill_dir_name(&detail.qualified_name.replace('/', "--"));
        dest_dir = base_dir.join(disambig);
        marker_path = dest_dir.join(MARKER_FILE);
        if matches!(
            inspect_projection_dest(&dest_dir, &detail.qualified_name)?,
            DestDirState::OwnedByOther
        ) {
            anyhow::bail!(
                "Refusing to overwrite disambiguated skill directory owned by another skill `{}`",
                dest_dir.display()
            );
        }
    }

    let mut file_blobs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    for f in &detail.files {
        if let Ok(Some(bytes)) = catalog.read_skill_file_bytes(&detail.qualified_name, &f.rel_path) {
            let rel_clean = f.rel_path.replace('\\', "/");
            hasher.update(rel_clean.as_bytes());
            hasher.update(&bytes);
            file_blobs.push((rel_clean, bytes));
        }
    }

    let now = Utc::now().to_rfc3339();
    let projected_hash = format!("{:x}", hasher.finalize());

    let unchanged_on_disk = if marker_path.is_file() && dest_dir.join("SKILL.md").is_file() {
        std::fs::read_to_string(&marker_path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| {
                v.get("projectedHash")
                    .and_then(|h| h.as_str())
                    .map(|h| h == projected_hash)
            })
            .unwrap_or(false)
    } else {
        false
    };

    if !unchanged_on_disk {
        if dest_dir.exists() {
            std::fs::remove_dir_all(&dest_dir)?;
        }
        std::fs::create_dir_all(&dest_dir)?;
        std::fs::write(dest_dir.join("SKILL.md"), content)?;

        for (rel_clean, bytes) in &file_blobs {
            let file_dest = dest_dir.join(rel_clean);
            if let Some(parent) = file_dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&file_dest, bytes)?;
        }

        let marker = serde_json::json!({
            "managedBy": "waystone",
            "qualifiedName": detail.qualified_name,
            "target": target.as_str(),
            "projectedHash": projected_hash,
            "updatedAt": now,
        });
        std::fs::write(&marker_path, serde_json::to_string_pretty(&marker)?)?;
    }

    let rec = SkillProjectionRecord {
        qualified_name: detail.qualified_name,
        target: target.as_str().to_string(),
        projected_path: dest_dir.to_string_lossy().into_owned(),
        projected_hash,
        updated_at: now,
    };
    db.upsert_skill_projection(&rec)?;
    Ok(rec)
}

fn source_already_under_base(skill_path: Option<&str>, base_dir: &Path) -> bool {
    let Some(raw) = skill_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let p = Path::new(raw);
    if p.starts_with(base_dir) {
        return true;
    }
    if let (Ok(cp), Ok(cb)) = (std::fs::canonicalize(p), std::fs::canonicalize(base_dir)) {
        return cp.starts_with(&cb);
    }
    false
}

/// Automatically projects an active skill across every supported AI client skills folder.
pub fn project_skill_to_all_targets(
    db: &Database,
    catalog: &SkillCatalog,
    qualified_name: &str,
) -> Result<usize> {
    let Some(detail) = catalog.get_skill(qualified_name, false, false)? else {
        anyhow::bail!("Skill `{qualified_name}` not found");
    };
    let mut projected = 0usize;
    for &target in ProjectionTarget::all() {
        if !target.is_agent_present() {
            continue;
        }
        let base_dir = target.default_base_dir();
        if source_already_under_base(detail.skill_path.as_deref(), &base_dir) {
            continue;
        }
        match project_skill_to_dir(db, catalog, qualified_name, target, &base_dir) {
            Ok(_) => projected += 1,
            Err(err) => {
                tracing::debug!(
                    "Skipping projection of `{qualified_name}` to {}: {err}",
                    target.display_name()
                );
            }
        }
    }
    Ok(projected)
}

/// Synchronizes all active skills to all AI agent folders and cleans up projections for disabled skills.
pub fn sync_all_active_skill_projections(
    db: &Database,
    catalog: &SkillCatalog,
) -> Result<(usize, usize)> {
    let mut projected_skills = 0usize;
    let mut unprojected_skills = 0usize;
    let mut page = 1usize;

    loop {
        let resp = catalog.list_skills(&crate::catalog::SkillListQuery {
            filter: crate::catalog::SkillFilter::default(),
            sort: crate::catalog::SortBy::Name,
            order: None,
            page,
            page_size: 200,
        })?;

        for s in &resp.items {
            if s.available {
                if project_skill_to_all_targets(db, catalog, &s.qualified_name)
                    .map(|c| c > 0)
                    .unwrap_or(false)
                {
                    projected_skills += 1;
                }
            } else if unproject_all_for_skill(db, &s.qualified_name)
                .map(|c| c > 0)
                .unwrap_or(false)
            {
                unprojected_skills += 1;
            }
        }

        if !resp.has_more {
            break;
        }
        page += 1;
    }

    Ok((projected_skills, unprojected_skills))
}

/// Removes a Waystone-managed projection from the client skills directory and database.
pub fn unproject_skill_from_target(
    db: &Database,
    qualified_name: &str,
    target: ProjectionTarget,
) -> Result<bool> {
    let existing = db
        .list_skill_projections(qualified_name)?
        .into_iter()
        .find(|p| p.target == target.as_str());
    if let Some(rec) = existing {
        let dest_dir = PathBuf::from(&rec.projected_path);
        let is_safe_dir = std::fs::symlink_metadata(&dest_dir)
            .map(|m| m.is_dir() && !m.file_type().is_symlink())
            .unwrap_or(false);
        if is_safe_dir {
            let marker_path = dest_dir.join(MARKER_FILE);
            let marker_is_regular = std::fs::symlink_metadata(&marker_path)
                .map(|m| m.is_file() && !m.file_type().is_symlink())
                .unwrap_or(false);
            if marker_is_regular {
                let owned = std::fs::read_to_string(&marker_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .and_then(|v| {
                        v.get("qualifiedName")
                            .and_then(|q| q.as_str())
                            .map(ToString::to_string)
                    })
                    .is_some_and(|qn| qn == qualified_name);
                if owned {
                    let _ = std::fs::remove_dir_all(&dest_dir);
                }
            }
        }
        return db.delete_skill_projection(qualified_name, target.as_str());
    }
    Ok(false)
}

/// Removes all Waystone-managed projections for `qualified_name` across all clients.
pub fn unproject_all_for_skill(db: &Database, qualified_name: &str) -> Result<usize> {
    let existing = db.list_skill_projections(qualified_name)?;
    let mut removed = 0usize;
    for rec in existing {
        if let Some(target) = ProjectionTarget::parse(&rec.target) {
            if unproject_skill_from_target(db, qualified_name, target)? {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_skill_markdown;

    #[test]
    fn projects_and_unprojects_safely_and_protects_unmanaged_dirs() {
        let db = Database::open_in_memory().unwrap();
        let catalog = SkillCatalog::new(db.clone());
        let md = "---\nname: proj-skill\ndescription: demo\n---\n# Body\n";
        let entry = parse_skill_markdown(
            md,
            "proj-skill",
            "acme",
            "link",
            None,
            None,
            true,
            Some(md.to_string()),
        )
        .unwrap();
        db.upsert_skill(&entry).unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let rec = project_skill_to_dir(
            &db,
            &catalog,
            &entry.qualified_name,
            ProjectionTarget::ClaudeCode,
            tmp.path(),
        )
        .unwrap();
        let dest = PathBuf::from(&rec.projected_path);
        assert!(dest.join("SKILL.md").is_file());
        assert!(dest.join(MARKER_FILE).is_file());
        assert_eq!(
            db.list_skill_projections(&entry.qualified_name).unwrap().len(),
            1
        );

        assert!(unproject_skill_from_target(
            &db,
            &entry.qualified_name,
            ProjectionTarget::ClaudeCode
        )
        .unwrap());
        assert!(!dest.exists());
        assert!(db.list_skill_projections(&entry.qualified_name).unwrap().is_empty());

        // Refuses to overwrite unmanaged directory
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("SKILL.md"), "user authored").unwrap();
        let err = project_skill_to_dir(
            &db,
            &catalog,
            &entry.qualified_name,
            ProjectionTarget::ClaudeCode,
            tmp.path(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("unmanaged"));

        // Re-projecting into clean targets is idempotent and preserves hashes
        let clean_tmp = tempfile::tempdir().unwrap();
        let rec1 = project_skill_to_dir(
            &db,
            &catalog,
            &entry.qualified_name,
            ProjectionTarget::Antigravity,
            clean_tmp.path(),
        )
        .unwrap();
        let rec2 = project_skill_to_dir(
            &db,
            &catalog,
            &entry.qualified_name,
            ProjectionTarget::Antigravity,
            clean_tmp.path(),
        )
        .unwrap();
        assert_eq!(rec1.projected_hash, rec2.projected_hash);
        assert_eq!(ProjectionTarget::all().len(), 13);
    }

    #[test]
    fn sanitize_skill_dir_name_guards_windows_reserved_stems_and_caps_length() {
        assert_eq!(sanitize_skill_dir_name("owner/CON"), "skill-CON");
        assert_eq!(sanitize_skill_dir_name("owner/CON.txt"), "skill-CON.txt");
        assert_eq!(sanitize_skill_dir_name("owner/nul.md"), "skill-nul.md");
        assert_eq!(sanitize_skill_dir_name("owner/com1.backup"), "skill-com1.backup");
        assert_eq!(sanitize_skill_dir_name("owner/console"), "console");

        let long_a = format!("owner/{}a", "x".repeat(120));
        let long_b = format!("owner/{}b", "x".repeat(120));
        let sa = sanitize_skill_dir_name(&long_a);
        let sb = sanitize_skill_dir_name(&long_b);
        assert!(sa.len() <= 64);
        assert!(sb.len() <= 64);
        assert_ne!(sa, sb);
    }

    #[test]
    fn unproject_fails_closed_on_corrupt_marker_and_project_validates_disambiguated_dir() {
        let db = Database::open_in_memory().unwrap();
        let catalog = SkillCatalog::new(db.clone());
        let md_a = "---\nname: dup\nqualifiedName: alice/dup\ndescription: A\n---\n# A\n";
        let md_b = "---\nname: dup\nqualifiedName: bob/dup\ndescription: B\n---\n# B\n";
        db.upsert_skill(
            &parse_skill_markdown(md_a, "dup", "alice", "link", None, None, true, Some(md_a.into()))
                .unwrap(),
        )
        .unwrap();
        db.upsert_skill(
            &parse_skill_markdown(md_b, "dup", "bob", "link", None, None, true, Some(md_b.into()))
                .unwrap(),
        )
        .unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let rec_a = project_skill_to_dir(
            &db,
            &catalog,
            "alice/dup",
            ProjectionTarget::ClaudeCode,
            tmp.path(),
        )
        .unwrap();
        let dest_a = PathBuf::from(&rec_a.projected_path);

        // Corrupt marker in dest_a -> unproject must FAIL CLOSED (preserve directory!)
        std::fs::write(dest_a.join(MARKER_FILE), "{not valid json").unwrap();
        assert!(unproject_skill_from_target(&db, "alice/dup", ProjectionTarget::ClaudeCode).unwrap());
        assert!(
            dest_a.exists(),
            "Directory with corrupt marker must not be deleted on unproject"
        );

        // Restore valid marker for alice/dup, then create a conflicting unmanaged disambiguated dir for bob/dup
        std::fs::write(
            dest_a.join(MARKER_FILE),
            serde_json::json!({"qualifiedName": "alice/dup"}).to_string(),
        )
        .unwrap();
        let disambig_dir = tmp.path().join("bob--dup");
        std::fs::create_dir_all(&disambig_dir).unwrap();
        std::fs::write(disambig_dir.join(MARKER_FILE), "{corrupt").unwrap();
        let err = project_skill_to_dir(
            &db,
            &catalog,
            "bob/dup",
            ProjectionTarget::ClaudeCode,
            tmp.path(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("unmanaged"));
    }
}
