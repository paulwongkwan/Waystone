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
    let fm = extract_frontmatter(content).unwrap_or_default();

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

    let resolved_plugin = fm
        .plugin
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or(plugin_id);

    let resolved_source_url = fm
        .source_url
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
        source_url: resolved_source_url,
        etag: None,
        skill_path,
        inline_content,
        available,
        files: Vec::new(),
    })
}

/// Parses a skill folder containing `SKILL.md` and hashes sibling resource manifests.
pub fn parse_skill_dir(dir: &Path, default_owner: &str, source: &str) -> Result<SkillIndexEntry> {
    let skill_md = dir.join("SKILL.md");
    let content = std::fs::read_to_string(&skill_md)
        .with_context(|| format!("Failed to read {}", skill_md.display()))?;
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
        if sub_dir.is_dir() {
            collect_files_manifest(dir, &sub_dir, &mut files)?;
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
) -> Result<()> {
    for entry in std::fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files_manifest(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let meta = std::fs::metadata(&path)?;
            let bytes = std::fs::read(&path)?;
            let mut hasher = Sha256::new();
            hasher.update(&bytes);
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

fn extract_frontmatter(content: &str) -> Option<RawFrontmatter> {
    let trimmed = content.trim_start_matches('\u{feff}');
    let rest = trimmed.strip_prefix("---\r\n").or_else(|| trimmed.strip_prefix("---\n"))?;
    let end = rest
        .find("\n---\r\n")
        .or_else(|| rest.find("\n---\n"))
        .or_else(|| rest.find("\r\n---\r\n"))
        .or_else(|| rest.find("\r\n---\n"))?;
    let yaml_block = &rest[..end];
    serde_yaml::from_str::<RawFrontmatter>(yaml_block).ok()
}

fn extract_first_paragraph(content: &str) -> String {
    let body = if let Some(rest) = content
        .trim_start_matches('\u{feff}')
        .strip_prefix("---\n")
        .or_else(|| content.trim_start_matches('\u{feff}').strip_prefix("---\r\n"))
    {
        if let Some(end) = rest.find("\n---") {
            &rest[end + 4..]
        } else {
            content
        }
    } else {
        content
    };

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
}
