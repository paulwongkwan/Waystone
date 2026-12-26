use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;
use url::Url;
use waystone_core::{waystone_data_dir, CatalogFreshness, Database, SkillFileEntry, SkillIndexEntry};

use crate::parser::parse_skill_markdown;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillLinkTarget {
    RawMarkdown {
        raw_url: String,
        display_url: String,
    },
    GitHubTree {
        owner: String,
        repo: String,
        branch: Option<String>,
        path: String,
        display_url: String,
    },
    RemoteJsonCatalog {
        url: String,
    },
    DirectUrl {
        url: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSyncReport {
    pub url: String,
    pub synced_skills: Vec<String>,
    pub count: usize,
    pub freshness: CatalogFreshness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillUpdateResult {
    pub qualified_name: String,
    pub status: String, // "updated" | "unchanged" | "failed"
    pub source_url: Option<String>,
    pub message: String,
    pub freshness: CatalogFreshness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkUpdateReport {
    pub updated: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub results: Vec<SkillUpdateResult>,
    pub freshness: CatalogFreshness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillUpdateProgress {
    pub current: usize,
    pub total: usize,
    pub label: String,
    pub updated: usize,
    pub unchanged: usize,
    pub failed: usize,
}

fn is_valid_repo_segment(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// Normalizes a user-supplied URL or `owner/repo` shorthand (GitHub/GitLab blob/tree/repo, raw `SKILL.md`, or JSON catalog).
pub fn normalize_github_url(raw: &str) -> Result<SkillLinkTarget> {
    let trimmed = raw.trim();
    if !trimmed.contains("://") && !trimmed.contains(char::is_whitespace) {
        let parts: Vec<&str> = trimmed.trim_matches('/').split('/').collect();
        if parts.len() == 2
            && is_valid_repo_segment(parts[0])
            && is_valid_repo_segment(parts[1])
            && !parts[1].to_ascii_lowercase().ends_with(".md")
            && !parts[1].to_ascii_lowercase().ends_with(".json")
        {
            let owner = parts[0].to_string();
            let repo = parts[1].trim_end_matches(".git").to_string();
            let display_url = format!("https://github.com/{owner}/{repo}");
            return Ok(SkillLinkTarget::GitHubTree {
                owner,
                repo,
                branch: None,
                path: String::new(),
                display_url,
            });
        }
    }

    let parsed = Url::parse(trimmed).with_context(|| format!("Invalid skill link URL `{trimmed}`"))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        anyhow::bail!("Skill link URL must use http:// or https://");
    }

    if parsed.host_str() == Some("gitlab.com") {
        let segs: Vec<&str> = parsed
            .path_segments()
            .map(|s| s.filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        if let Some(dash_idx) = segs.iter().position(|&s| s == "-") {
            if dash_idx >= 2
                && segs.get(dash_idx + 1) == Some(&"blob")
                && segs.len() >= dash_idx + 4
            {
                let group_repo = segs[..dash_idx].join("/");
                let branch = segs[dash_idx + 2];
                let rest = segs[dash_idx + 3..].join("/");
                let raw_url = format!("https://gitlab.com/{group_repo}/-/raw/{branch}/{rest}");
                return Ok(SkillLinkTarget::RawMarkdown {
                    raw_url,
                    display_url: trimmed.to_string(),
                });
            }
        }
    }

    if parsed.host_str() == Some("github.com") {
        let segs: Vec<&str> = parsed
            .path_segments()
            .map(|s| s.filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();

        if segs.len() >= 5 && segs[2] == "blob" {
            let owner = segs[0];
            let repo = segs[1];
            let branch = segs[3];
            let rest = segs[4..].join("/");
            let raw_url = format!("https://raw.githubusercontent.com/{owner}/{repo}/{branch}/{rest}");
            return Ok(SkillLinkTarget::RawMarkdown {
                raw_url,
                display_url: trimmed.to_string(),
            });
        }

        if segs.len() >= 4 && segs[2] == "tree" {
            let owner = segs[0].to_string();
            let repo = segs[1].to_string();
            let branch = segs[3].to_string();
            let path = if segs.len() > 4 {
                segs[4..].join("/")
            } else {
                String::new()
            };
            return Ok(SkillLinkTarget::GitHubTree {
                owner,
                repo,
                branch: Some(branch),
                path,
                display_url: trimmed.to_string(),
            });
        }

        if segs.len() == 2 {
            let owner = segs[0].to_string();
            let repo = segs[1].trim_end_matches(".git").to_string();
            return Ok(SkillLinkTarget::GitHubTree {
                owner,
                repo,
                branch: None,
                path: String::new(),
                display_url: trimmed.to_string(),
            });
        }
    }

    if parsed.path().to_ascii_lowercase().ends_with(".json") {
        return Ok(SkillLinkTarget::RemoteJsonCatalog {
            url: trimmed.to_string(),
        });
    }

    Ok(SkillLinkTarget::DirectUrl {
        url: trimmed.to_string(),
    })
}

fn is_insecure_skill_urls_allowed() -> bool {
    cfg!(test)
        || std::env::var("WAYSTONE_ALLOW_INSECURE_SKILL_URLS")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
}

fn is_disallowed_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let octets = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || octets[0] == 0
                || (octets[0] == 100 && (octets[1] & 0xC0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(std::net::IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
        }
    }
}

fn validate_remote_skill_url_with_policy(raw: &str, allow_insecure: bool) -> Result<Url> {
    let parsed = Url::parse(raw).context("Invalid skill URL")?;
    if !allow_insecure && parsed.scheme() != "https" {
        anyhow::bail!("Skill URL must use https:// (got `{}`)", parsed.scheme());
    }
    if !matches!(parsed.scheme(), "http" | "https") {
        anyhow::bail!("Unsupported skill URL scheme `{}`", parsed.scheme());
    }
    let Some(host) = parsed.host_str() else {
        anyhow::bail!("Skill URL missing host");
    };
    if !allow_insecure {
        let norm_host = host.trim_end_matches('.').to_ascii_lowercase();
        if norm_host == "localhost"
            || norm_host.ends_with(".localhost")
            || norm_host.ends_with(".local")
            || norm_host.ends_with(".internal")
        {
            anyhow::bail!("Skill URL host `{host}` is blocked by SSRF policy");
        }
        if let Ok(ip) = norm_host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
            if is_disallowed_ip(ip) {
                anyhow::bail!("Skill URL IP `{ip}` is blocked by SSRF policy");
            }
        }
    }
    Ok(parsed)
}

pub(crate) fn validate_remote_skill_url(raw: &str) -> Result<Url> {
    validate_remote_skill_url_with_policy(raw, is_insecure_skill_urls_allowed())
}

async fn read_body_capped(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    if let Some(cl) = resp.content_length() {
        if cl > max_bytes as u64 {
            anyhow::bail!("Response size ({cl} bytes) exceeds limit of {max_bytes} bytes");
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            anyhow::bail!("Response body exceeded {max_bytes} byte limit");
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

struct SsrfSafeDnsResolver {
    allow_insecure: bool,
}

impl reqwest::dns::Resolve for SsrfSafeDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let allow_insecure = self.allow_insecure;
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("DNS lookup returned no addresses for `{host}`"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            if !allow_insecure {
                for addr in &addrs {
                    if is_disallowed_ip(addr.ip()) {
                        return Err(Box::new(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!(
                                "Resolved IP `{}` for `{host}` is blocked by SSRF policy",
                                addr.ip()
                            ),
                        ))
                            as Box<dyn std::error::Error + Send + Sync>);
                    }
                }
            }
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

fn build_http_client() -> Result<reqwest::Client> {
    let allow_insecure = is_insecure_skill_urls_allowed();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects");
        }
        if let Err(err) =
            validate_remote_skill_url_with_policy(attempt.url().as_str(), allow_insecure)
        {
            return attempt.error(err);
        }
        attempt.follow()
    });
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .redirect(policy)
        .dns_resolver(std::sync::Arc::new(SsrfSafeDnsResolver { allow_insecure }))
        .user_agent("Waystone/0.1 (Cross-Platform Skill Gateway)")
        .build()?)
}

/// Fetches and indexes a skill link (raw `SKILL.md`, GitHub `blob`/`tree`/repo, or JSON catalog).
pub async fn add_or_sync_skill_link(db: &Database, raw_url: &str) -> Result<SkillSyncReport> {
    add_or_sync_skill_link_with_token(db, raw_url, None).await
}

/// Token-aware variant of [`add_or_sync_skill_link`] supporting optional GitHub bearer auth.
pub async fn add_or_sync_skill_link_with_token(
    db: &Database,
    raw_url: &str,
    github_token: Option<&str>,
) -> Result<SkillSyncReport> {
    add_or_sync_skill_link_with_progress(db, raw_url, github_token, |_| {}).await
}

/// Token- and progress-aware variant of [`add_or_sync_skill_link`].
pub async fn add_or_sync_skill_link_with_progress<F>(
    db: &Database,
    raw_url: &str,
    github_token: Option<&str>,
    mut on_progress: F,
) -> Result<SkillSyncReport>
where
    F: FnMut(SkillUpdateProgress),
{
    let client = build_http_client()?;
    let target = normalize_github_url(raw_url)?;
    let mut synced = Vec::new();

    match target {
        SkillLinkTarget::RawMarkdown {
            raw_url: raw_md_url,
            display_url,
        } => {
            on_progress(SkillUpdateProgress {
                current: 0,
                total: 1,
                label: display_url.clone(),
                updated: 0,
                unchanged: 0,
                failed: 0,
            });
            let qname = sync_markdown_url(
                &client,
                db,
                &raw_md_url,
                Some(&display_url),
                "link",
                true,
                None,
                github_token,
            )
            .await?;
            synced.push(qname);
            on_progress(SkillUpdateProgress {
                current: 1,
                total: 1,
                label: display_url,
                updated: 1,
                unchanged: 0,
                failed: 0,
            });
        }
        SkillLinkTarget::GitHubTree {
            owner,
            repo,
            branch,
            path,
            ..
        } => {
            synced = sync_github_tree_with_bases_progress(
                &client,
                db,
                &owner,
                &repo,
                branch.as_deref(),
                &path,
                github_token,
                "https://api.github.com",
                "https://raw.githubusercontent.com",
                &mut on_progress,
            )
            .await?;
        }
        SkillLinkTarget::RemoteJsonCatalog { url } => {
            on_progress(SkillUpdateProgress {
                current: 0,
                total: 1,
                label: url.clone(),
                updated: 0,
                unchanged: 0,
                failed: 0,
            });
            validate_remote_skill_url(&url)?;
            let resp = client.get(&url).send().await?;
            if !resp.status().is_success() {
                anyhow::bail!("HTTP {} fetching {}", resp.status(), url);
            }
            let bytes = read_body_capped(resp, 5 * 1024 * 1024).await?;
            let body = String::from_utf8(bytes).context("Catalog JSON is not valid UTF-8")?;
            synced = import_json_catalog_str(db, &body, &format!("link:{url}"))?;
            on_progress(SkillUpdateProgress {
                current: 1,
                total: 1,
                label: url,
                updated: synced.len(),
                unchanged: 0,
                failed: 0,
            });
        }
        SkillLinkTarget::DirectUrl { url } => {
            validate_remote_skill_url(&url)?;
            on_progress(SkillUpdateProgress {
                current: 0,
                total: 1,
                label: url.clone(),
                updated: 0,
                unchanged: 0,
                failed: 0,
            });
            let mut req = client.get(&url);
            if let Some(tok) = github_token {
                if url.starts_with("https://") && is_github_url(&url) {
                    req = req.bearer_auth(tok);
                }
            }
            let resp = req.send().await?;
            if !resp.status().is_success() {
                anyhow::bail!("HTTP {} fetching {}", resp.status(), url);
            }
            let etag = resp
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string);
            let ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_lowercase();
            let is_json_hint = ct.contains("json") || url.to_ascii_lowercase().ends_with(".json");
            let bytes = read_body_capped(resp, if is_json_hint { 5 * 1024 * 1024 } else { 1024 * 1024 }).await?;
            let body = String::from_utf8(bytes).context("Skill response is not valid UTF-8")?;
            let trimmed = body.trim_start();
            if ct.contains("json") || trimmed.starts_with('{') || trimmed.starts_with('[') {
                synced = import_json_catalog_str(db, &body, &format!("link:{url}"))?;
            } else {
                let qname = save_and_upsert_markdown_with_files(
                    db,
                    &body,
                    &url,
                    etag,
                    None,
                    "link",
                    true,
                    None,
                    Vec::new(),
                )?;
                synced.push(qname);
            }
            on_progress(SkillUpdateProgress {
                current: 1,
                total: 1,
                label: url,
                updated: synced.len(),
                unchanged: 0,
                failed: 0,
            });
        }
    }

    let freshness = db.bump_catalog_revision(None)?;
    Ok(SkillSyncReport {
        url: raw_url.trim().to_string(),
        count: synced.len(),
        synced_skills: synced,
        freshness,
    })
}

/// Updates a single skill from its `source_url` (using conditional `If-None-Match` ETag)
/// or reloads it from its local `skill_path` if not URL-backed.
pub async fn update_single_skill(db: &Database, qualified_name: &str) -> Result<SkillUpdateResult> {
    update_single_skill_with_token(db, qualified_name, None).await
}

/// Token-aware variant of [`update_single_skill`] forwarding optional GitHub bearer auth.
pub async fn update_single_skill_with_token(
    db: &Database,
    qualified_name: &str,
    github_token: Option<&str>,
) -> Result<SkillUpdateResult> {
    let Some(info) = db.get_skill_link_info(qualified_name)? else {
        anyhow::bail!("Skill `{qualified_name}` not found");
    };
    let source_url = info.source_url;
    let etag = info.etag;
    let skill_path = info.skill_path;
    let plugin_id = info.plugin_id;
    let available = info.available;

    if let Some(url) = source_url.filter(|u| !u.trim().is_empty()) {
        let client = build_http_client()?;
        let fetch_url = match normalize_github_url(&url)? {
            SkillLinkTarget::RawMarkdown { raw_url, .. } => raw_url,
            _ => url.clone(),
        };
        validate_remote_skill_url(&fetch_url)?;

        let mut req = client.get(&fetch_url);
        if let Some(tok) = github_token.map(str::trim).filter(|s| !s.is_empty()) {
            if fetch_url.starts_with("https://") && is_github_url(&fetch_url) {
                req = req.bearer_auth(tok);
            }
        }
        if let Some(ref tag) = etag {
            req = req.header(reqwest::header::IF_NONE_MATCH, tag.as_str());
        }
        let resp = req.send().await?;

        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            db.touch_skill_synced(qualified_name, etag.as_deref())?;
            let freshness = db.get_freshness()?;
            return Ok(SkillUpdateResult {
                qualified_name: qualified_name.to_string(),
                status: "unchanged".into(),
                source_url: Some(url),
                message: "Up to date (304 Not Modified)".into(),
                freshness,
            });
        }

        if !resp.status().is_success() {
            anyhow::bail!("HTTP {} updating `{qualified_name}` from {fetch_url}", resp.status());
        }

        let new_etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let bytes = read_body_capped(resp, 1024 * 1024).await?;
        let body = String::from_utf8(bytes).context("Skill markdown is not valid UTF-8")?;
        let existing_files = db
            .with_conn(|c| Database::get_skill_files(c, qualified_name))
            .unwrap_or_default();
        let _ = save_and_upsert_markdown_with_existing_files(
            db,
            &body,
            &url,
            new_etag,
            plugin_id,
            "link:updated",
            available,
            Some(qualified_name),
            existing_files,
            skill_path.as_deref(),
        )?;
        let freshness = db.bump_catalog_revision(None)?;
        return Ok(SkillUpdateResult {
            qualified_name: qualified_name.to_string(),
            status: "updated".into(),
            source_url: Some(url),
            message: "Updated from source link".into(),
            freshness,
        });
    }

    if let Some(sp) = skill_path {
        let path = PathBuf::from(&sp);
        if path.is_file() {
            if let Some(dir) = path.parent() {
                let owner_fallback = qualified_name
                    .split('/')
                    .next()
                    .unwrap_or("local");
                let mut entry = crate::parser::parse_skill_dir(dir, owner_fallback, "local")?;
                entry.qualified_name = qualified_name.to_string();
                entry.plugin_id = plugin_id;
                entry.available = available;
                db.upsert_skill(&entry)?;
                let freshness = db.bump_catalog_revision(None)?;
                return Ok(SkillUpdateResult {
                    qualified_name: qualified_name.to_string(),
                    status: "updated".into(),
                    source_url: None,
                    message: "Reloaded in-place from local SKILL.md".into(),
                    freshness,
                });
            }
        }
    }

    let freshness = db.get_freshness()?;
    Ok(SkillUpdateResult {
        qualified_name: qualified_name.to_string(),
        status: "unchanged".into(),
        source_url: None,
        message: "No updatable source link or local path".into(),
        freshness,
    })
}

/// Updates all configured skill links and all individual skills that have a `source_url`.
pub async fn update_all_linked_skills(
    db: &Database,
    configured_links: &[String],
) -> Result<BulkUpdateReport> {
    update_all_linked_skills_with_token(db, configured_links, None).await
}

/// Token-aware variant of [`update_all_linked_skills`].
pub async fn update_all_linked_skills_with_token(
    db: &Database,
    configured_links: &[String],
    github_token: Option<&str>,
) -> Result<BulkUpdateReport> {
    update_all_linked_skills_with_progress(db, configured_links, github_token, |_| {}).await
}

/// Token- and progress-aware variant of [`update_all_linked_skills`].
pub async fn update_all_linked_skills_with_progress<F>(
    db: &Database,
    configured_links: &[String],
    github_token: Option<&str>,
    mut on_progress: F,
) -> Result<BulkUpdateReport>
where
    F: FnMut(SkillUpdateProgress),
{
    let mut updated = 0usize;
    let mut unchanged = 0usize;
    let mut failed = 0usize;
    let mut results = Vec::new();

    let existing_linked = db.list_linked_skills()?;
    let existing_urls: HashSet<String> = existing_linked
        .iter()
        .map(|s| s.source_url.trim().to_ascii_lowercase())
        .collect();

    let pending_links: Vec<String> = configured_links
        .iter()
        .filter(|link| {
            !match normalize_github_url(link) {
                Ok(SkillLinkTarget::RawMarkdown {
                    raw_url,
                    display_url,
                }) => {
                    existing_urls.contains(&raw_url.to_ascii_lowercase())
                        || existing_urls.contains(&display_url.to_ascii_lowercase())
                }
                Ok(SkillLinkTarget::DirectUrl { url }) => {
                    existing_urls.contains(&url.to_ascii_lowercase())
                }
                _ => false,
            }
        })
        .cloned()
        .collect();

    let total = (pending_links.len() + existing_linked.len()).max(1);
    let mut processed = 0usize;
    let mut handled_qnames: HashSet<String> = HashSet::new();

    for link in &pending_links {
        on_progress(SkillUpdateProgress {
            current: processed,
            total,
            label: link.clone(),
            updated,
            unchanged,
            failed,
        });

        match add_or_sync_skill_link_with_token(db, link, github_token).await {
            Ok(report) => {
                for qname in report.synced_skills {
                    if handled_qnames.insert(qname.clone()) {
                        updated += 1;
                        results.push(SkillUpdateResult {
                            qualified_name: qname,
                            status: "updated".into(),
                            source_url: Some(link.clone()),
                            message: "Synced from configured skill link".into(),
                            freshness: report.freshness.clone(),
                        });
                    }
                }
            }
            Err(err) => {
                failed += 1;
                results.push(SkillUpdateResult {
                    qualified_name: link.clone(),
                    status: "failed".into(),
                    source_url: Some(link.clone()),
                    message: err.to_string(),
                    freshness: db.get_freshness()?,
                });
            }
        }
        processed += 1;
        on_progress(SkillUpdateProgress {
            current: processed,
            total,
            label: link.clone(),
            updated,
            unchanged,
            failed,
        });
    }

    for item in existing_linked {
        if handled_qnames.contains(&item.qualified_name) {
            processed += 1;
            continue;
        }
        on_progress(SkillUpdateProgress {
            current: processed,
            total,
            label: item.qualified_name.clone(),
            updated,
            unchanged,
            failed,
        });
        match update_single_skill_with_token(db, &item.qualified_name, github_token).await {
            Ok(res) => {
                if res.status == "updated" {
                    updated += 1;
                } else {
                    unchanged += 1;
                }
                results.push(res);
            }
            Err(err) => {
                failed += 1;
                results.push(SkillUpdateResult {
                    qualified_name: item.qualified_name.clone(),
                    status: "failed".into(),
                    source_url: Some(item.source_url),
                    message: err.to_string(),
                    freshness: db.get_freshness()?,
                });
            }
        }
        processed += 1;
        on_progress(SkillUpdateProgress {
            current: processed,
            total,
            label: item.qualified_name,
            updated,
            unchanged,
            failed,
        });
    }

    let freshness = db.bump_catalog_revision(None)?;
    Ok(BulkUpdateReport {
        updated,
        unchanged,
        failed,
        results,
        freshness,
    })
}

fn is_github_url(raw_url: &str) -> bool {
    Url::parse(raw_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case("api.github.com") || h.eq_ignore_ascii_case("raw.githubusercontent.com") || h.eq_ignore_ascii_case("github.com")))
        .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
async fn sync_markdown_url(
    client: &reqwest::Client,
    db: &Database,
    fetch_url: &str,
    display_url: Option<&str>,
    source: &str,
    available: bool,
    force_qname: Option<&str>,
    github_token: Option<&str>,
) -> Result<String> {
    validate_remote_skill_url(fetch_url)?;
    let mut req = client.get(fetch_url);
    if let Some(tok) = github_token {
        if fetch_url.starts_with("https://") && is_github_url(fetch_url) {
            req = req.bearer_auth(tok);
        }
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {} fetching {}", resp.status(), fetch_url);
    }
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let bytes = read_body_capped(resp, 1024 * 1024).await?;
    let body = String::from_utf8(bytes).context("Skill markdown is not valid UTF-8")?;
    let canonical = display_url.unwrap_or(fetch_url);
    save_and_upsert_markdown_with_files(
        db,
        &body,
        canonical,
        etag,
        None,
        source,
        available,
        force_qname,
        Vec::new(),
    )
}

#[allow(clippy::too_many_arguments)]
fn save_and_upsert_markdown_with_files(
    db: &Database,
    body: &str,
    source_url: &str,
    etag: Option<String>,
    plugin_id: Option<String>,
    source: &str,
    available: bool,
    force_qname: Option<&str>,
    sibling_files: Vec<(String, Vec<u8>)>,
) -> Result<String> {
    let default_name = infer_name_from_url(source_url);
    let default_owner = infer_owner_from_url(source_url);
    let mut entry = parse_skill_markdown(
        body,
        &default_name,
        &default_owner,
        source,
        None,
        plugin_id,
        available,
        Some(body.to_string()),
    )?;

    if let Some(fq) = force_qname {
        entry.qualified_name = fq.to_string();
    }
    if !source_url.trim().is_empty() {
        entry.source_url = Some(source_url.to_string());
    }
    entry.etag = etag;

    // Persist on disk so `SKILL.md` body isn't kept in RAM
    let safe_owner = sanitize_segment(&entry.owner);
    let safe_name = sanitize_segment(&entry.name);
    let skill_dir = waystone_data_dir()
        .join("linked-skills")
        .join(safe_owner)
        .join(safe_name);
    let _ = std::fs::create_dir_all(&skill_dir);
    let skill_file = skill_dir.join("SKILL.md");
    if std::fs::write(&skill_file, body).is_ok() {
        entry.skill_path = Some(skill_file.to_string_lossy().into_owned());
        entry.inline_content = None;

        let mut file_entries = Vec::new();
        for (rel_raw, bytes) in sibling_files {
            let norm = rel_raw.replace('\\', "/");
            let rel_path = std::path::Path::new(&norm);
            if rel_path.is_absolute()
                || rel_path.components().any(|c| {
                    matches!(
                        c,
                        std::path::Component::ParentDir
                            | std::path::Component::RootDir
                            | std::path::Component::Prefix(_)
                    )
                })
            {
                continue;
            }
            let target = skill_dir.join(rel_path);
            if let Some(parent) = target.parent() {
                if std::fs::create_dir_all(parent).is_err() {
                    continue;
                }
            }
            if std::fs::write(&target, &bytes).is_ok() {
                let mut h = Sha256::new();
                h.update(&bytes);
                file_entries.push(SkillFileEntry {
                    rel_path: norm,
                    size_bytes: bytes.len() as u64,
                    sha256: format!("{:x}", h.finalize()),
                });
            }
        }
        file_entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        entry.files = file_entries;
    }

    let qname = entry.qualified_name.clone();
    db.upsert_skill(&entry)?;
    Ok(qname)
}

#[allow(clippy::too_many_arguments)]
fn save_and_upsert_markdown_with_existing_files(
    db: &Database,
    body: &str,
    source_url: &str,
    etag: Option<String>,
    plugin_id: Option<String>,
    source: &str,
    available: bool,
    force_qname: Option<&str>,
    existing_files: Vec<SkillFileEntry>,
    old_skill_path: Option<&str>,
) -> Result<String> {
    let default_name = infer_name_from_url(source_url);
    let default_owner = infer_owner_from_url(source_url);
    let mut entry = parse_skill_markdown(
        body,
        &default_name,
        &default_owner,
        source,
        None,
        plugin_id,
        available,
        Some(body.to_string()),
    )?;

    if let Some(fq) = force_qname {
        entry.qualified_name = fq.to_string();
    }
    if !source_url.trim().is_empty() {
        entry.source_url = Some(source_url.to_string());
    }
    entry.etag = etag;
    entry.files = existing_files;

    let linked_root = waystone_data_dir().join("linked-skills");
    let safe_owner = sanitize_segment(&entry.owner);
    let safe_name = sanitize_segment(&entry.name);
    let skill_dir = linked_root.join(safe_owner).join(safe_name);
    let _ = std::fs::create_dir_all(&skill_dir);
    let skill_file = skill_dir.join("SKILL.md");
    if std::fs::write(&skill_file, body).is_ok() {
        entry.skill_path = Some(skill_file.to_string_lossy().into_owned());
        entry.inline_content = None;

        // If frontmatter owner/name changed the storage directory, relocate existing sibling
        // files to the new directory and clean up the old managed directory so siblings aren't
        // orphaned or broken.
        if let Some(old_dir) = old_skill_path.and_then(|p| std::path::Path::new(p).parent()) {
            let same_dir = match (std::fs::canonicalize(old_dir), std::fs::canonicalize(&skill_dir)) {
                (Ok(a), Ok(b)) => a == b,
                _ => old_dir == skill_dir,
            };
            if !same_dir && old_dir.is_dir() {
                let mut relocated = Vec::new();
                for f in &entry.files {
                    let norm = f.rel_path.replace('\\', "/");
                    let rel = std::path::Path::new(&norm);
                    if rel.is_absolute()
                        || rel.components().any(|c| {
                            matches!(
                                c,
                                std::path::Component::ParentDir
                                    | std::path::Component::RootDir
                                    | std::path::Component::Prefix(_)
                            )
                        })
                    {
                        continue;
                    }
                    let src = old_dir.join(rel);
                    let dst = skill_dir.join(rel);
                    if src.is_file() {
                        if let Some(parent) = dst.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if std::fs::copy(&src, &dst).is_ok() {
                            relocated.push(f.clone());
                        }
                    } else if dst.is_file() {
                        relocated.push(f.clone());
                    }
                }
                entry.files = relocated;

                if let (Ok(canon_root), Ok(canon_old)) = (
                    std::fs::canonicalize(&linked_root),
                    std::fs::canonicalize(old_dir),
                ) {
                    if canon_old.starts_with(&canon_root) && canon_old != canon_root {
                        let _ = std::fs::remove_dir_all(&canon_old);
                    }
                }
            }
        }
    }

    let qname = entry.qualified_name.clone();
    db.upsert_skill(&entry)?;
    Ok(qname)
}

#[derive(Debug, Deserialize)]
struct GitRepoMeta {
    default_branch: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GitTreeEntry {
    path: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct GitTreeResponse {
    tree: Vec<GitTreeEntry>,
    #[serde(default)]
    truncated: bool,
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
async fn sync_github_tree_with_bases(
    client: &reqwest::Client,
    db: &Database,
    owner: &str,
    repo: &str,
    branch: Option<&str>,
    path: &str,
    github_token: Option<&str>,
    api_base: &str,
    raw_base: &str,
) -> Result<Vec<String>> {
    let mut noop = |_| {};
    sync_github_tree_with_bases_progress(
        client,
        db,
        owner,
        repo,
        branch,
        path,
        github_token,
        api_base,
        raw_base,
        &mut noop,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn sync_github_tree_with_bases_progress<F>(
    client: &reqwest::Client,
    db: &Database,
    owner: &str,
    repo: &str,
    branch: Option<&str>,
    path: &str,
    github_token: Option<&str>,
    api_base: &str,
    raw_base: &str,
    on_progress: &mut F,
) -> Result<Vec<String>>
where
    F: FnMut(SkillUpdateProgress),
{
    const MAX_SKILLS_PER_REPO: usize = 60;
    const MAX_SIBLINGS_PER_SKILL: usize = 20;
    const MAX_SIBLING_BYTES: u64 = 512 * 1024;

    let api_base = api_base.trim_end_matches('/');
    let raw_base = raw_base.trim_end_matches('/');
    let token = github_token.map(str::trim).filter(|s| !s.is_empty());

    let resolved_branch = if let Some(b) = branch.map(str::trim).filter(|s| !s.is_empty()) {
        b.to_string()
    } else {
        let meta_url = format!("{api_base}/repos/{owner}/{repo}");
        let mut req = client
            .get(&meta_url)
            .header("Accept", "application/vnd.github+json");
        if let Some(tok) = token {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await?;
        if resp.status().is_success() {
            read_body_capped(resp, 1024 * 1024)
                .await
                .ok()
                .and_then(|bytes| serde_json::from_slice::<GitRepoMeta>(&bytes).ok())
                .and_then(|m| m.default_branch)
                .filter(|b| !b.trim().is_empty())
                .unwrap_or_else(|| "main".to_string())
        } else {
            "main".to_string()
        }
    };

    let tree_url = format!(
        "{api_base}/repos/{owner}/{repo}/git/trees/{resolved_branch}?recursive=1"
    );
    let mut tree_req = client
        .get(&tree_url)
        .header("Accept", "application/vnd.github+json");
    if let Some(tok) = token {
        tree_req = tree_req.bearer_auth(tok);
    }
    let tree_resp = tree_req.send().await?;
    if !tree_resp.status().is_success() {
        anyhow::bail!("GitHub Git Trees API HTTP {} for {}", tree_resp.status(), tree_url);
    }
    let tree_bytes = read_body_capped(tree_resp, 5 * 1024 * 1024).await?;
    let tree_data: GitTreeResponse =
        serde_json::from_slice(&tree_bytes).context("Failed to parse GitHub Git Trees JSON")?;
    if tree_data.truncated {
        tracing::warn!(
            "GitHub Trees API response for `{owner}/{repo}` was truncated; some skills or sibling files may be omitted."
        );
    }

    let prefix = path.trim_matches('/');
    let prefix_slash = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };

    let skill_blobs: Vec<String> = tree_data
        .tree
        .iter()
        .filter(|e| e.kind == "blob")
        .filter(|e| prefix.is_empty() || e.path == prefix || e.path.starts_with(&prefix_slash))
        .filter(|e| {
            e.path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
        })
        .take(MAX_SKILLS_PER_REPO)
        .map(|e| e.path.clone())
        .collect();

    if skill_blobs.is_empty() {
        anyhow::bail!("No SKILL.md files found at GitHub URL `{tree_url}`");
    }

    let total_blobs = skill_blobs.len().max(1);
    let mut synced = Vec::new();
    for (idx, skill_path_in_repo) in skill_blobs.into_iter().enumerate() {
        on_progress(SkillUpdateProgress {
            current: idx,
            total: total_blobs,
            label: skill_path_in_repo.clone(),
            updated: synced.len(),
            unchanged: 0,
            failed: 0,
        });
        let raw_skill_url =
            format!("{raw_base}/{owner}/{repo}/{resolved_branch}/{skill_path_in_repo}");
        let mut s_req = client.get(&raw_skill_url);
        if let Some(tok) = token {
            s_req = s_req.bearer_auth(tok);
        }
        let Ok(resp) = s_req.send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let Ok(skill_bytes) = read_body_capped(resp, 1024 * 1024).await else {
            continue;
        };
        let Ok(body) = String::from_utf8(skill_bytes) else {
            continue;
        };

        let dir_prefix = skill_path_in_repo
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or("");
        let dir_slash = if dir_prefix.is_empty() {
            String::new()
        } else {
            format!("{dir_prefix}/")
        };

        let mut sibling_files = Vec::new();
        for blob in tree_data
            .tree
            .iter()
            .filter(|e| e.kind == "blob" && e.size.unwrap_or(0) <= MAX_SIBLING_BYTES)
        {
            let rel = if dir_prefix.is_empty() {
                blob.path.as_str()
            } else if let Some(stripped) = blob.path.strip_prefix(&dir_slash) {
                stripped
            } else {
                continue;
            };
            if !(rel.starts_with("references/")
                || rel.starts_with("scripts/")
                || rel.starts_with("assets/"))
            {
                continue;
            }
            if sibling_files.len() >= MAX_SIBLINGS_PER_SKILL {
                break;
            }
            let raw_sib_url =
                format!("{raw_base}/{owner}/{repo}/{resolved_branch}/{}", blob.path);
            let mut f_req = client.get(&raw_sib_url);
            if let Some(tok) = token {
                f_req = f_req.bearer_auth(tok);
            }
            if let Ok(fr) = f_req.send().await {
                if fr.status().is_success() {
                    if let Ok(bytes) = read_body_capped(fr, MAX_SIBLING_BYTES as usize).await {
                        sibling_files.push((rel.to_string(), bytes));
                    }
                }
            }
        }

        if let Ok(qname) = save_and_upsert_markdown_with_files(
            db,
            &body,
            &raw_skill_url,
            etag,
            None,
            "link:github",
            true,
            None,
            sibling_files,
        ) {
            synced.push(qname.clone());
            on_progress(SkillUpdateProgress {
                current: idx + 1,
                total: total_blobs,
                label: qname,
                updated: synced.len(),
                unchanged: 0,
                failed: 0,
            });
        }
    }

    if synced.is_empty() {
        anyhow::bail!("No readable SKILL.md files found at GitHub URL `{tree_url}`");
    }
    Ok(synced)
}

#[derive(Debug, Deserialize)]
struct RemoteJsonSkill {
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

/// Shared JSON skill catalog importer used by both remote skill links and local `import_json_catalog`.
pub fn import_json_catalog_str(db: &Database, raw: &str, source_name: &str) -> Result<Vec<String>> {
    const MAX_CATALOG_ITEMS: usize = 500;
    let val: serde_json::Value = serde_json::from_str(raw)?;
    let arr = if val.is_array() {
        serde_json::from_value::<Vec<RemoteJsonSkill>>(val)?
    } else if let Some(skills_val) = val.get("skills").cloned() {
        serde_json::from_value::<Vec<RemoteJsonSkill>>(skills_val)?
    } else {
        anyhow::bail!("Catalog JSON must be an array or an object with a `skills` array");
    };

    let mut synced = Vec::new();
    for item in arr.into_iter().take(MAX_CATALOG_ITEMS) {
        let name = item.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        let owner = item
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if source_name.starts_with("import:") { "community" } else { "remote" })
            .to_string();
        let qname = item
            .qualified_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("{owner}/{name}"));
        let tags: Vec<String> = item
            .tags
            .into_iter()
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        let source_url = item
            .source_url
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty() && validate_remote_skill_url(u).is_ok());

        let entry = SkillIndexEntry {
            qualified_name: qname.clone(),
            name,
            owner,
            description: item.description,
            category: item.category.filter(|c| !c.trim().is_empty()),
            tags,
            version: item.version,
            license: item.license,
            plugin_id: None,
            source: source_name.to_string(),
            source_url,
            etag: None,
            skill_path: None,
            inline_content: item.content,
            available: true,
            files: Vec::<SkillFileEntry>::new(),
            requires_plugins: Vec::new(),
            requires_tools: Vec::new(),
            homepage_url: None,
            pinned_commit: None,
        };
        db.upsert_skill(&entry)?;
        synced.push(qname);
    }
    Ok(synced)
}

#[cfg(test)]
#[allow(dead_code)]
fn import_json_str(db: &Database, raw: &str, catalog_url: &str) -> Result<Vec<String>> {
    import_json_catalog_str(db, raw, &format!("link:{catalog_url}"))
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

fn sanitize_segment(s: &str) -> String {
    const MAX_SEGMENT_LEN: usize = 64;
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let short_hash = || {
        let mut h = Sha256::new();
        h.update(s.as_bytes());
        format!("{:x}", h.finalize())
    };
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '_') {
        return short_hash()[..12].to_string();
    }
    let reserved = is_windows_reserved_name(&cleaned) || is_windows_reserved_name(s);
    let modified = cleaned != s;
    let too_long = cleaned.len() > MAX_SEGMENT_LEN;
    if !reserved && !modified && !too_long {
        return cleaned;
    }
    let hash = short_hash();
    let prefix_base = if reserved {
        format!("seg-{cleaned}")
    } else {
        cleaned
    };
    let max_prefix = MAX_SEGMENT_LEN - 9;
    let prefix = if prefix_base.len() > max_prefix {
        &prefix_base[..max_prefix]
    } else {
        prefix_base.as_str()
    };
    format!("{prefix}-{}", &hash[..8])
}

fn infer_name_from_url(url: &str) -> String {
    if let Ok(u) = Url::parse(url) {
        let segs: Vec<&str> = u
            .path_segments()
            .map(|s| s.filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        if let Some(last) = segs.last() {
            if last.eq_ignore_ascii_case("SKILL.md") && segs.len() >= 2 {
                return segs[segs.len() - 2].to_string();
            }
            return last.trim_end_matches(".md").to_string();
        }
    }
    "linked-skill".to_string()
}

fn infer_owner_from_url(url: &str) -> String {
    if let Ok(u) = Url::parse(url) {
        if let Some(host) = u.host_str() {
            if host == "raw.githubusercontent.com" || host == "github.com" || host == "gitlab.com" {
                if let Some(owner) = u.path_segments().and_then(|mut s| s.next()) {
                    if !owner.is_empty() {
                        return owner.to_string();
                    }
                }
            }
            return host.to_string();
        }
    }
    "remote".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{header, HeaderMap, StatusCode},
        response::IntoResponse,
        routing::get,
        Router,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };
    use tokio::net::TcpListener;

    static DATA_DIR_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn normalizes_github_blob_and_tree_urls() {
        assert_eq!(
            normalize_github_url(
                "https://github.com/cloudflare/skills/blob/main/skills/cloudflare/SKILL.md"
            )
            .unwrap(),
            SkillLinkTarget::RawMarkdown {
                raw_url: "https://raw.githubusercontent.com/cloudflare/skills/main/skills/cloudflare/SKILL.md".into(),
                display_url: "https://github.com/cloudflare/skills/blob/main/skills/cloudflare/SKILL.md".into(),
            }
        );

        assert_eq!(
            normalize_github_url("https://github.com/cloudflare/skills").unwrap(),
            SkillLinkTarget::GitHubTree {
                owner: "cloudflare".into(),
                repo: "skills".into(),
                branch: None,
                path: String::new(),
                display_url: "https://github.com/cloudflare/skills".into(),
            }
        );

        assert_eq!(
            normalize_github_url("cloudflare/skills").unwrap(),
            SkillLinkTarget::GitHubTree {
                owner: "cloudflare".into(),
                repo: "skills".into(),
                branch: None,
                path: String::new(),
                display_url: "https://github.com/cloudflare/skills".into(),
            }
        );

        assert_eq!(
            normalize_github_url("https://gitlab.com/acme/tools/-/blob/main/skills/demo/SKILL.md")
                .unwrap(),
            SkillLinkTarget::RawMarkdown {
                raw_url: "https://gitlab.com/acme/tools/-/raw/main/skills/demo/SKILL.md".into(),
                display_url: "https://gitlab.com/acme/tools/-/blob/main/skills/demo/SKILL.md"
                    .into(),
            }
        );
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn link_sync_and_conditional_etag_update_work() {
        let _guard = DATA_DIR_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let version = Arc::new(AtomicUsize::new(1));
        let v_clone = Arc::clone(&version);
        let app = Router::new().route(
            "/skill/SKILL.md",
            get(move |headers: HeaderMap| {
                let ver = v_clone.load(Ordering::Relaxed);
                async move {
                    let expected_etag = format!("\"v{ver}\"");
                    if let Some(inm) = headers
                        .get(header::IF_NONE_MATCH)
                        .and_then(|v| v.to_str().ok())
                    {
                        if inm == expected_etag {
                            return StatusCode::NOT_MODIFIED.into_response();
                        }
                    }
                    let body = format!(
                        "---\nname: remote-demo\nqualifiedName: acme/remote-demo\nversion: \"{ver}.0\"\ndescription: Version {ver} description\n---\n# Body v{ver}\n"
                    );
                    (
                        StatusCode::OK,
                        [(header::ETAG, expected_etag)],
                        body,
                    )
                        .into_response()
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let db = Database::open_in_memory().unwrap();
        let url = format!("http://{addr}/skill/SKILL.md");

        let report = add_or_sync_skill_link(&db, &url).await.unwrap();
        assert_eq!(report.count, 1);
        assert_eq!(report.synced_skills, vec!["acme/remote-demo"]);

        // 1st update while still v1 -> 304 Not Modified -> unchanged
        let u1 = update_single_skill(&db, "acme/remote-demo").await.unwrap();
        assert_eq!(u1.status, "unchanged");

        // Bump server to v2 -> update_single_skill fetches new version
        version.store(2, Ordering::Relaxed);
        let mut events = Vec::new();
        let bulk = update_all_linked_skills_with_progress(&db, &[], None, |p| events.push(p))
            .await
            .unwrap();
        assert_eq!(bulk.updated, 1);
        assert!(events.iter().any(|p| p.total == 1 && p.current == 1 && p.updated == 1));

        // Still v2 -> update_single_skill hits 304 unchanged
        let u2 = update_single_skill(&db, "acme/remote-demo").await.unwrap();
        assert_eq!(u2.status, "unchanged");

        let cat = crate::SkillCatalog::new(db);
        let detail = cat.get_skill("acme/remote-demo", true, false).unwrap().unwrap();
        assert_eq!(detail.version.as_deref(), Some("2.0"));
        assert_eq!(detail.source_url.as_deref(), Some(url.as_str()));
        assert!(detail.content.unwrap().contains("Body v2"));
        std::env::remove_var("WAYSTONE_DATA_DIR");
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn github_tree_api_syncs_skills_and_sibling_files_in_one_tree_call() {
        let _guard = DATA_DIR_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let tree_hits = Arc::new(AtomicUsize::new(0));
        let auth_seen = Arc::new(Mutex::new(None::<String>));
        let th = Arc::clone(&tree_hits);
        let au = Arc::clone(&auth_seen);

        let app = Router::new()
            .route(
                "/api/repos/acme/skills",
                get(|| async { axum::Json(serde_json::json!({ "default_branch": "main" })) }),
            )
            .route(
                "/api/repos/acme/skills/git/trees/main",
                get(move |headers: HeaderMap| {
                    th.fetch_add(1, Ordering::Relaxed);
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(ToString::to_string);
                    *au.lock().unwrap() = auth;
                    async {
                        axum::Json(serde_json::json!({
                            "tree": [
                                { "path": "skills/demo/SKILL.md", "type": "blob", "size": 120 },
                                { "path": "skills/demo/references/cheatsheet.md", "type": "blob", "size": 40 },
                                { "path": "skills/demo/scripts/check.ps1", "type": "blob", "size": 25 },
                                { "path": "README.md", "type": "blob", "size": 50 }
                            ]
                        }))
                    }
                }),
            )
            .route(
                "/raw/acme/skills/main/skills/demo/SKILL.md",
                get(|| async {
                    "---\nname: demo\nqualifiedName: acme/demo\ndescription: Demo skill\n---\n# Demo\n"
                }),
            )
            .route(
                "/raw/acme/skills/main/skills/demo/references/cheatsheet.md",
                get(|| async { "## Cheatsheet\nUse search_tools first.\n" }),
            )
            .route(
                "/raw/acme/skills/main/skills/demo/scripts/check.ps1",
                get(|| async { "Write-Output 'ok'\n" }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = build_http_client().unwrap();
        let db = Database::open_in_memory().unwrap();
        let synced = sync_github_tree_with_bases(
            &client,
            &db,
            "acme",
            "skills",
            None,
            "",
            Some("ghp_test_secret"),
            &format!("http://{addr}/api"),
            &format!("http://{addr}/raw"),
        )
        .await
        .unwrap();

        assert_eq!(synced, vec!["acme/demo"]);
        assert_eq!(tree_hits.load(Ordering::Relaxed), 1);
        assert_eq!(
            auth_seen.lock().unwrap().as_deref(),
            Some("Bearer ghp_test_secret")
        );

        let cat = crate::SkillCatalog::new(db);
        let detail = cat.get_skill("acme/demo", true, false).unwrap().unwrap();
        let rels: Vec<String> = detail.files.iter().map(|f| f.rel_path.clone()).collect();
        assert_eq!(
            rels,
            vec!["references/cheatsheet.md", "scripts/check.ps1"]
        );
        assert_eq!(
            cat.read_skill_file("acme/demo", "references/cheatsheet.md")
                .unwrap()
                .as_deref(),
            Some("## Cheatsheet\nUse search_tools first.\n")
        );
        std::env::remove_var("WAYSTONE_DATA_DIR");
    }

    #[test]
    fn ssrf_policy_blocks_ipv4_mapped_ipv6_cgnat_multicast_zero_net_and_trailing_dot_hosts() {
        // Blocked URLs under strict (non-insecure) policy
        for bad in [
            "http://example.com/SKILL.md",
            "https://localhost/SKILL.md",
            "https://localhost./SKILL.md",
            "https://sub.localhost/SKILL.md",
            "https://sub.localhost./SKILL.md",
            "https://printer.local./SKILL.md",
            "https://meta.internal./SKILL.md",
            "https://127.0.0.1/SKILL.md",
            "https://0.0.0.1/SKILL.md",
            "https://0.1.2.3/SKILL.md",
            "https://100.64.0.1/SKILL.md",
            "https://100.127.255.254/SKILL.md",
            "https://224.0.0.1/SKILL.md",
            "https://[::ffff:127.0.0.1]/SKILL.md",
            "https://[::ffff:10.0.0.1]/SKILL.md",
            "https://[::ffff:169.254.169.254]/SKILL.md",
            "https://[ff02::1]/SKILL.md",
        ] {
            assert!(
                validate_remote_skill_url_with_policy(bad, false).is_err(),
                "Expected SSRF policy to block {bad}"
            );
        }

        // Allowed public HTTPS URLs
        assert!(validate_remote_skill_url_with_policy("https://example.com/SKILL.md", false).is_ok());
        assert!(validate_remote_skill_url_with_policy("https://8.8.8.8/SKILL.md", false).is_ok());
    }

    #[tokio::test]
    async fn ssrf_dns_resolver_blocks_localhost_resolution_when_strict() {
        use reqwest::dns::Resolve;
        let resolver = SsrfSafeDnsResolver {
            allow_insecure: false,
        };
        let name: reqwest::dns::Name = "localhost".parse().unwrap();
        let res = resolver.resolve(name).await;
        assert!(
            res.is_err(),
            "Expected strict DNS resolver to block localhost resolving to loopback"
        );
    }

    #[test]
    fn sanitize_segment_guards_windows_reserved_names_caps_len_and_avoids_collisions() {
        assert_eq!(sanitize_segment("acme"), "acme");
        assert_eq!(sanitize_segment("my-skill_1"), "my-skill_1");

        for reserved in ["CON", "con", "NUL", "CON.txt", "nul.md", "COM1.json", "LPT9.yaml"] {
            let s = sanitize_segment(reserved);
            assert!(
                !is_windows_reserved_name(&s),
                "Sanitized segment for {reserved:?} must not be reserved: {s:?}"
            );
        }

        // Distinct punctuation-mutated inputs must not collide
        assert_ne!(sanitize_segment("a:b"), sanitize_segment("a?b"));

        // Long names are capped and distinct
        let long_a = format!("{}a", "x".repeat(120));
        let long_b = format!("{}b", "x".repeat(120));
        let sa = sanitize_segment(&long_a);
        let sb = sanitize_segment(&long_b);
        assert!(sa.len() <= 64);
        assert!(sb.len() <= 64);
        assert_ne!(sa, sb);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn update_single_skill_relocates_sibling_files_when_frontmatter_name_changes() {
        let _guard = DATA_DIR_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("WAYSTONE_DATA_DIR", dir.path());

        let app = Router::new().route(
            "/skill/SKILL.md",
            get(|| async {
                "---\nname: renamed-demo\nowner: new-owner\ndescription: Renamed v2\n---\n# Renamed\n"
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let db = Database::open_in_memory().unwrap();
        let url = format!("http://{addr}/skill/SKILL.md");
        let initial_md =
            "---\nname: orig-demo\nowner: orig-owner\nqualifiedName: orig-owner/orig-demo\ndescription: v1\n---\n# v1\n";
        save_and_upsert_markdown_with_files(
            &db,
            initial_md,
            &url,
            None,
            None,
            "link",
            true,
            None,
            vec![("references/guide.md".into(), b"hello sibling".to_vec())],
        )
        .unwrap();

        let old_dir = dir.path().join("linked-skills").join("orig-owner").join("orig-demo");
        assert!(old_dir.join("references/guide.md").is_file());

        let res = update_single_skill(&db, "orig-owner/orig-demo").await.unwrap();
        assert_eq!(res.status, "updated");

        let cat = crate::SkillCatalog::new(db);
        assert_eq!(
            cat.read_skill_file("orig-owner/orig-demo", "references/guide.md")
                .unwrap()
                .as_deref(),
            Some("hello sibling")
        );
        assert!(
            !old_dir.exists(),
            "Old linked-skills directory should be cleaned up after relocation"
        );
        std::env::remove_var("WAYSTONE_DATA_DIR");
    }
}
