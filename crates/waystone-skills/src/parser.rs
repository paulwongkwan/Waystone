use anyhow::{Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;
use waystone_core::{SkillFileEntry, SkillIndexEntry};

#[derive(Debug, Deserialize, Default)]
struct RawFrontmatter {
    name: Option<String>,
    description: Option<String>,
    owner: Option<String>,
    #[serde(alias = "qualifiedName")]
    qualified_name: Option<String>,
    category: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    license: Option<String>,
    version: Option<String>,
    plugin: Option<String>,
    #[serde(default, alias = "sourceUrl", alias = "url")]
    source_url: Option<String>,
    #[serde(default, alias = "requiresPlugins")]
    requires_plugins: Vec<String>,
    #[serde(default, alias = "requiresTools")]
    requires_tools: Vec<String>,
    #[serde(default, alias = "homepageUrl", alias = "homepage")]
    homepage_url: Option<String>,
    #[serde(default, alias = "pinnedCommit")]
    pinned_commit: Option<String>,
    #[serde(default)]
    metadata: Option<RawMetadata>,
}

#[derive(Debug, Deserialize, Default)]
struct RawMetadata {
    author: Option<String>,
    version: Option<String>,
}

/// Parses a `SKILL.md` document's YAML frontmatter and optional metadata without caching the body.
#[allow(clippy::too_many_arguments)]
pub fn parse_skill_markdown(
    content: &str,
    default_name: &str,
    default_owner: &str,
    source: &str,
    skill_path: Option<String>,
    plugin_id: Option<String>,
    available: bool,
    inline_content: Option<String>,
) -> Result<SkillIndexEntry> {
    let fm = extract_frontmatter(content)?.unwrap_or_default();

    let name = fm
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_name)
        .to_string();

    let owner = fm
        .owner
        .as_deref()
        .or_else(|| fm.metadata.as_ref().and_then(|m| m.author.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_owner)
        .to_string();

    let qualified_name = fm
        .qualified_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("{owner}/{name}"));

    let description = fm
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| extract_first_paragraph(content));

    let category = fm
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut tag_set = BTreeSet::new();
    for t in fm.tags {
        let norm = t.trim().to_lowercase();
        if !norm.is_empty() {
            tag_set.insert(norm);
        }
    }

    let version = fm
        .version
        .or_else(|| fm.metadata.and_then(|m| m.version))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    // Caller-supplied `plugin_id` takes precedence so untrusted frontmatter cannot hijack a plugin namespace.
    let resolved_plugin = plugin_id.or_else(|| {
        fm.plugin
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    });

    // Frontmatter `homepage`/`sourceUrl` is informational only (`homepage_url`); user-approved
    // sync URLs (`source_url`) are populated solely by explicit link/catalog sync callers.
    let resolved_homepage = fm
        .homepage_url
        .or(fm.source_url)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Ok(SkillIndexEntry {
        qualified_name,
        name,
        owner,
        description,
        category,
        tags: tag_set.into_iter().collect(),
        version,
        license: fm.license.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        plugin_id: resolved_plugin,
        source: source.to_string(),
        source_url: None,
        etag: None,
        skill_path,
        inline_content,
        available,
        files: Vec::new(),
        requires_plugins: fm.requires_plugins,
        requires_tools: fm.requires_tools,
        homepage_url: resolved_homepage,
        pinned_commit: fm.pinned_commit,
    })
}

pub(crate) const MAX_SKILL_MD_BYTES: u64 = 2 * 1024 * 1024;

pub(crate) fn read_file_to_string_capped(path: &Path, max_bytes: u64) -> Result<String> {
    use std::io::Read;
    let file = std::fs::File::open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    if let Ok(meta) = file.metadata() {
        if meta.len() > max_bytes {
            anyhow::bail!(
                "File {} ({} bytes) exceeds maximum size of {} bytes",
                path.display(),
                meta.len(),
                max_bytes
            );
        }
    }
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .with_context(|| format!("Failed to read {}", path.display()))?;
    if buf.len() as u64 > max_bytes {
        anyhow::bail!(
            "File {} exceeds maximum size of {} bytes",
            path.display(),
            max_bytes
        );
    }
    String::from_utf8(buf).with_context(|| format!("File {} is not valid UTF-8", path.display()))
}

/// Parses a skill folder containing `SKILL.md` and hashes sibling resource manifests.
pub fn parse_skill_dir(dir: &Path, default_owner: &str, source: &str) -> Result<SkillIndexEntry> {
    let skill_md = dir.join("SKILL.md");
    let content = read_file_to_string_capped(&skill_md, MAX_SKILL_MD_BYTES)?;
    let default_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unnamed-skill");

    let mut entry = parse_skill_markdown(
        &content,
        default_name,
        default_owner,
        source,
        Some(skill_md.to_string_lossy().into_owned()),
        None,
        true,
        None,
    )?;

    let mut files = Vec::new();
    for sub in ["references", "scripts", "assets"] {
        let sub_dir = dir.join(sub);
        if let Ok(meta) = std::fs::symlink_metadata(&sub_dir) {
            if !meta.file_type().is_symlink() && meta.is_dir() {
                collect_files_manifest(dir, &sub_dir, &mut files, 0)?;
            }
        }
    }
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    entry.files = files;
    Ok(entry)
}

fn collect_files_manifest(
    root: &Path,
    current: &Path,
    out: &mut Vec<SkillFileEntry>,
    depth: usize,
) -> Result<()> {
    const MAX_SIBLING_FILES: usize = 200;
    const MAX_SIBLING_BYTES: u64 = 2 * 1024 * 1024;
    const MAX_MANIFEST_DEPTH: usize = 16;
    if depth > MAX_MANIFEST_DEPTH {
        return Ok(());
    }
    for entry in std::fs::read_dir(current)? {
        if out.len() >= MAX_SIBLING_FILES {
            break;
        }
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files_manifest(root, &path, out, depth + 1)?;
        } else if meta.is_file() {
            if meta.len() > MAX_SIBLING_BYTES {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let mut file = std::io::BufReader::new(std::fs::File::open(&path)?);
            let mut hasher = Sha256::new();
            let mut buf = [0u8; 8192];
            loop {
                let n = std::io::Read::read(&mut file, &mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            let digest = format!("{:x}", hasher.finalize());
            out.push(SkillFileEntry {
                rel_path: rel,
                size_bytes: meta.len(),
                sha256: digest,
            });
        }
    }
    Ok(())
}

fn split_frontmatter(content: &str) -> Result<Option<(&str, &str)>> {
    let trimmed = content.trim_start_matches('\u{feff}');
    let Some(rest) = trimmed
        .strip_prefix("---\r\n")
        .or_else(|| trimmed.strip_prefix("---\n"))
    else {
        return Ok(None);
    };
    let mut offset = 0usize;
    while offset < rest.len() {
        let remaining = &rest[offset..];
        let (line, line_len) = match remaining.find('\n') {
            Some(nl) => (&remaining[..nl], nl + 1),
            None => (remaining, remaining.len()),
        };
        let line_no_cr = line.strip_suffix('\r').unwrap_or(line);
        if line_no_cr == "---" {
            let yaml_block = &rest[..offset];
            let body = &rest[offset + line_len..];
            return Ok(Some((yaml_block, body)));
        }
        offset += line_len;
    }
    anyhow::bail!("Unterminated YAML frontmatter block");
}

fn extract_frontmatter(content: &str) -> Result<Option<RawFrontmatter>> {
    let Some((yaml_block, _)) = split_frontmatter(content)? else {
        return Ok(None);
    };
    if yaml_block.trim().is_empty() {
        return Ok(Some(RawFrontmatter::default()));
    }
    let parsed = serde_yaml::from_str::<RawFrontmatter>(yaml_block)
        .context("Invalid YAML frontmatter")?;
    Ok(Some(parsed))
}

/// Lints a `SKILL.md` document and returns human-readable warnings/errors.
pub fn lint_skill_markdown(content: &str) -> Vec<String> {
    let mut issues = Vec::new();
    match extract_frontmatter(content) {
        Err(e) => issues.push(format!("Frontmatter error: {e}")),
        Ok(None) => issues.push("Missing YAML frontmatter (`--- ... ---`).".into()),
        Ok(Some(fm)) => {
            if fm.name.as_deref().is_none_or(|s| s.trim().is_empty()) {
                issues.push("Frontmatter is missing `name`.".into());
            }
            if fm.description.as_deref().is_none_or(|s| s.trim().is_empty()) {
                issues.push("Frontmatter is missing `description`.".into());
            }
        }
    }
    for finding in crate::security::scan_skill_security(content, &[]) {
        issues.push(format!("[{}] {}", finding.code, finding.message));
    }
    issues
}

fn extract_first_paragraph(content: &str) -> String {
    let body = split_frontmatter(content)
        .ok()
        .flatten()
        .map(|(_, b)| b)
        .unwrap_or(content);

    for line in body.lines() {
        let l = line.trim();
        if !l.is_empty() && !l.starts_with('#') && !l.starts_with("---") {
            return l.chars().take(240).collect();
        }
    }
    "Agent skill playbook".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_normalizes_empty_category_to_none() {
        let md = r#"---
name: git-review
qualifiedName: acme/git-review
description: Review diffs and commits.
owner: acme
category: "  "
tags: [Git, Review, git]
version: "1.0"
---
# Body
"#;
        let entry = parse_skill_markdown(md, "fallback", "local", "local", None, None, true, None)
            .unwrap();
        assert_eq!(entry.qualified_name, "acme/git-review");
        assert_eq!(entry.owner, "acme");
        assert_eq!(entry.category, None);
        assert_eq!(entry.tags, vec!["git", "review"]);
    }

    #[test]
    fn parses_empty_frontmatter_and_lf_with_crlf_rule_in_body() {
        let empty_fm = "---\n---\nFirst paragraph summary.\n";
        let entry = parse_skill_markdown(
            empty_fm,
            "empty-demo",
            "local",
            "local",
            None,
            None,
            true,
            None,
        )
        .unwrap();
        assert_eq!(entry.name, "empty-demo");
        assert_eq!(entry.description, "First paragraph summary.");

        // LF frontmatter followed by a body containing `\n---\r\n` horizontal rule
        let mixed_eol = "---\nname: mixed-eol\ndescription: Mixed EOL test\n---\n# Heading\nSection 1\n---\r\nSection 2\n";
        let entry2 = parse_skill_markdown(
            mixed_eol,
            "fallback",
            "local",
            "local",
            None,
            None,
            true,
            None,
        )
        .unwrap();
        assert_eq!(entry2.name, "mixed-eol");
        assert_eq!(entry2.description, "Mixed EOL test");
    }

    #[test]
    fn parse_skill_dir_rejects_oversized_skill_md() {
        let dir = tempfile::tempdir().unwrap();
        let big = "a".repeat((MAX_SKILL_MD_BYTES as usize) + 128);
        std::fs::write(dir.path().join("SKILL.md"), big).unwrap();
        let err = parse_skill_dir(dir.path(), "owner", "local").unwrap_err();
        assert!(err.to_string().contains("exceeds maximum size"));
    }
}
