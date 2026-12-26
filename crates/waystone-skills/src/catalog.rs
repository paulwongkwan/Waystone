use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, types::Value as SqlValue, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use thiserror::Error;
use waystone_core::{
    BatchSkillMetadata, CatalogFreshness, Database, SkillDetail, SkillSummary,
};

pub const UNCATEGORIZED_FILTER: &str = "__uncategorized__";

#[derive(Debug, Error)]
pub enum ValidationError {
    #[error("{0}")]
    BadRequest(String),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortBy {
    #[default]
    Name,
    Usage,
    Relevance,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    Asc,
    Desc,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SkillFilter {
    pub q: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub category: Option<String>,
    pub owner: Option<String>,
    pub plugin: Option<String>,
    pub source: Option<String>,
    pub available_only: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SkillListQuery {
    #[serde(flatten)]
    pub filter: SkillFilter,
    #[serde(default)]
    pub sort: SortBy,
    pub order: Option<SortOrder>,
    #[serde(default = "default_page")]
    pub page: usize,
    #[serde(default = "default_page_size")]
    pub page_size: usize,
}

fn default_page() -> usize {
    1
}

fn default_page_size() -> usize {
    20
}

impl Default for SkillListQuery {
    fn default() -> Self {
        Self {
            filter: SkillFilter::default(),
            sort: SortBy::Name,
            order: None,
            page: 1,
            page_size: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillListResponse {
    pub items: Vec<SkillSummary>,
    pub total: usize,
    pub page: usize,
    pub page_size: usize,
    pub has_more: bool,
    pub freshness: CatalogFreshness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopSkillStat {
    pub qualified_name: String,
    pub name: String,
    pub owner: String,
    pub usage_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillStatsResponse {
    pub total_skills: usize,
    pub available_skills: usize,
    pub unavailable_skills: usize,
    pub total_owners: usize,
    pub total_categories: usize,
    pub total_tags: usize,
    pub total_invocations: u64,
    pub top_skills: Vec<TopSkillStat>,
    pub freshness: CatalogFreshness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerSummary {
    pub owner: String,
    pub skill_count: usize,
    pub available_count: usize,
    pub total_usage: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillOwnersResponse {
    pub owners: Vec<OwnerSummary>,
    pub total_owners: usize,
    pub freshness: CatalogFreshness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchMetadataItem {
    pub qualified_name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BatchSkillMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchMetadataResponse {
    pub items: Vec<BatchMetadataItem>,
    pub requested_count: usize,
    pub unique_count: usize,
    pub freshness: CatalogFreshness,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FacetCount {
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillFacetsResponse {
    pub total_matching: usize,
    pub tags: Vec<FacetCount>,
    pub categories: Vec<FacetCount>,
    pub uncategorized_count: usize,
    pub owners: Vec<FacetCount>,
    pub freshness: CatalogFreshness,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillResolution {
    Found(String),
    Ambiguous(Vec<String>),
    NotFound,
}

fn parse_json_string_vec(raw: Option<String>) -> Vec<String> {
    raw.as_deref()
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
}

#[derive(Clone)]
pub struct SkillCatalog {
    db: Database,
}

impl SkillCatalog {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    /// Lists and searches skills. Filtering occurs strictly BEFORE pagination;
    /// ties break deterministically on `(name_lower ASC, qualified_name ASC)`.
    pub fn list_skills(&self, query: &SkillListQuery) -> Result<SkillListResponse> {
        let page = query.page.max(1);
        let page_size = query.page_size.clamp(1, 100);
        let offset = (page - 1).saturating_mul(page_size);

        let (where_sql, bind_vals) = build_filter_where(&query.filter);

        let effective_order = query.order.unwrap_or(match query.sort {
            SortBy::Name => SortOrder::Asc,
            SortBy::Usage | SortBy::Relevance => SortOrder::Desc,
        });

        let order_sql = match (query.sort, effective_order) {
            (SortBy::Name, SortOrder::Asc) => "s.name_lower ASC, LOWER(s.qualified_name) ASC",
            (SortBy::Name, SortOrder::Desc) => "s.name_lower DESC, LOWER(s.qualified_name) ASC",
            (SortBy::Usage | SortBy::Relevance, SortOrder::Desc) => {
                "s.usage_count DESC, s.name_lower ASC, LOWER(s.qualified_name) ASC"
            }
            (SortBy::Usage | SortBy::Relevance, SortOrder::Asc) => {
                "s.usage_count ASC, s.name_lower ASC, LOWER(s.qualified_name) ASC"
            }
        };

        self.db.with_conn(|c| {
            let count_sql = format!("SELECT COUNT(*) FROM skills s WHERE {where_sql}");
            let total_i64: i64 = c.query_row(
                &count_sql,
                rusqlite::params_from_iter(bind_vals.iter()),
                |r| r.get(0),
            )?;
            let total = total_i64.max(0) as usize;
            if offset >= total {
                let freshness = Database::read_freshness_conn(c)?;
                return Ok(SkillListResponse {
                    items: Vec::new(),
                    total,
                    page,
                    page_size,
                    has_more: false,
                    freshness,
                });
            }

            let list_sql = format!(
                "SELECT s.qualified_name, s.name, s.owner, s.description, s.category,
                        s.version, s.license, s.plugin_id, s.source, s.source_url, s.available,
                        s.usage_count, s.last_used_at, s.updated_at,
                        s.requires_plugins, s.requires_tools, s.homepage_url, s.pinned_commit
                 FROM skills s
                 WHERE {where_sql}
                 ORDER BY {order_sql}
                 LIMIT ? OFFSET ?"
            );

            let mut page_params = bind_vals.clone();
            page_params.push(SqlValue::Integer(page_size as i64));
            page_params.push(SqlValue::Integer(offset.min(i64::MAX as usize) as i64));

            let mut stmt = c.prepare(&list_sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(page_params.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, i64>(10)? != 0,
                    r.get::<_, i64>(11)?.max(0) as u64,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, String>(13)?,
                    r.get::<_, Option<String>>(14)?,
                    r.get::<_, Option<String>>(15)?,
                    r.get::<_, Option<String>>(16)?,
                    r.get::<_, Option<String>>(17)?,
                ))
            })?;

            let mut raw_items = Vec::new();
            let mut qnames = Vec::new();
            for r in rows {
                let row = r?;
                qnames.push(row.0.clone());
                raw_items.push(row);
            }
            let tags_map = Database::get_skill_tags_batch(c, &qnames)?;
            let mut items = Vec::with_capacity(raw_items.len());
            for (
                qualified_name,
                name,
                owner,
                description,
                category,
                version,
                license,
                plugin_id,
                source,
                source_url,
                available,
                usage_count,
                last_used_at,
                updated_at,
                requires_plugins_raw,
                requires_tools_raw,
                homepage_url,
                pinned_commit,
            ) in raw_items
            {
                let tags = tags_map.get(&qualified_name).cloned().unwrap_or_default();
                items.push(SkillSummary {
                    qualified_name,
                    name,
                    owner,
                    description,
                    category,
                    tags,
                    version,
                    license,
                    plugin_id,
                    source,
                    source_url,
                    available,
                    usage_count,
                    last_used_at,
                    updated_at,
                    requires_plugins: parse_json_string_vec(requires_plugins_raw),
                    requires_tools: parse_json_string_vec(requires_tools_raw),
                    homepage_url,
                    pinned_commit,
                });
            }

            let has_more = offset.saturating_add(items.len()) < total;
            let freshness = Database::read_freshness_conn(c)?;

            Ok(SkillListResponse {
                items,
                total,
                page,
                page_size,
                has_more,
                freshness,
            })
        })
    }

    /// Resolves a qualified skill name and returns detail metadata (+ optional `SKILL.md` content).
    pub fn get_skill(
        &self,
        qualified_name: &str,
        include_content: bool,
        record_usage: bool,
    ) -> Result<Option<SkillDetail>> {
        let now = Utc::now().to_rfc3339();
        self.db.with_conn_mut(|c| {
            let exists: Option<String> = c
                .query_row(
                    "SELECT qualified_name FROM skills WHERE qualified_name=?1",
                    params![qualified_name],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Ok(None);
            }

            if record_usage {
                c.execute(
                    "UPDATE skills SET usage_count = usage_count + 1, last_used_at = ?1 WHERE qualified_name = ?2",
                    params![now, qualified_name],
                )?;
            }

            let row = c.query_row(
                "SELECT qualified_name, name, owner, description, category, version, license,
                        plugin_id, source, source_url, skill_path, inline_content, available,
                        usage_count, last_used_at, last_synced_at, updated_at,
                        requires_plugins, requires_tools, homepage_url, pinned_commit
                 FROM skills WHERE qualified_name=?1",
                params![qualified_name],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, i64>(12)? != 0,
                        r.get::<_, i64>(13)?.max(0) as u64,
                        r.get::<_, Option<String>>(14)?,
                        r.get::<_, Option<String>>(15)?,
                        r.get::<_, String>(16)?,
                        r.get::<_, Option<String>>(17)?,
                        r.get::<_, Option<String>>(18)?,
                        r.get::<_, Option<String>>(19)?,
                        r.get::<_, Option<String>>(20)?,
                    ))
                },
            )?;

            let (
                qname,
                name,
                owner,
                description,
                category,
                version,
                license,
                plugin_id,
                source,
                source_url,
                skill_path,
                inline_content,
                available,
                usage_count,
                last_used_at,
                last_synced_at,
                updated_at,
                requires_plugins_raw,
                requires_tools_raw,
                homepage_url,
                pinned_commit,
            ) = row;

            let tags = Database::get_skill_tags(c, &qname)?;
            let files = Database::get_skill_files(c, &qname)?;
            let freshness = Database::read_freshness_conn(c)?;

            let content = if include_content {
                if let Some(ref p) = skill_path {
                    crate::parser::read_file_to_string_capped(
                        std::path::Path::new(p),
                        crate::parser::MAX_SKILL_MD_BYTES,
                    )
                    .ok()
                    .or(inline_content)
                } else {
                    inline_content
                }
            } else {
                None
            };

            Ok(Some(SkillDetail {
                qualified_name: qname,
                name,
                owner,
                description,
                category,
                tags,
                version,
                license,
                plugin_id,
                source,
                source_url,
                skill_path,
                available,
                usage_count,
                last_used_at,
                last_synced_at,
                updated_at,
                files,
                content,
                freshness,
                requires_plugins: parse_json_string_vec(requires_plugins_raw),
                requires_tools: parse_json_string_vec(requires_tools_raw),
                homepage_url,
                pinned_commit,
            }))
        })
    }

    /// Resolves an exact qualified name or unambiguous short skill name.
    pub fn resolve_qualified_name(&self, name_or_qname: &str) -> Result<SkillResolution> {
        let q = name_or_qname.trim();
        if q.is_empty() {
            return Ok(SkillResolution::NotFound);
        }

        self.db.with_conn(|c| {
            let exact: Option<String> = c
                .query_row(
                    "SELECT qualified_name FROM skills WHERE qualified_name=?1",
                    params![q],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(found) = exact {
                return Ok(SkillResolution::Found(found));
            }

            let mut stmt = c.prepare(
                "SELECT qualified_name FROM skills
                 WHERE LOWER(qualified_name)=LOWER(?1)
                 ORDER BY available DESC, qualified_name ASC",
            )?;
            let ci_matches: Vec<String> = stmt
                .query_map(params![q], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if ci_matches.len() == 1 {
                return Ok(SkillResolution::Found(ci_matches[0].clone()));
            } else if ci_matches.len() > 1 {
                return Ok(SkillResolution::Ambiguous(ci_matches));
            }

            if !q.contains('/') {
                let mut short_stmt = c.prepare(
                    "SELECT qualified_name FROM skills
                     WHERE name_lower=LOWER(?1)
                     ORDER BY available DESC, qualified_name ASC",
                )?;
                let short_matches: Vec<String> = short_stmt
                    .query_map(params![q], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                if short_matches.len() == 1 {
                    return Ok(SkillResolution::Found(short_matches[0].clone()));
                } else if short_matches.len() > 1 {
                    return Ok(SkillResolution::Ambiguous(short_matches));
                }
            }

            Ok(SkillResolution::NotFound)
        })
    }

    /// Reads an individual bundled file belonging to a skill on demand, confined strictly
    /// within the skill's directory.
    pub fn read_skill_file_bytes(&self, qualified_name: &str, rel_path: &str) -> Result<Option<Vec<u8>>> {
        let trimmed = rel_path.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let normalized_rel = trimmed.replace('\\', "/");
        let candidate = std::path::Path::new(&normalized_rel);
        if candidate.is_absolute()
            || candidate.components().any(|comp| {
                matches!(
                    comp,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Ok(None);
        }
        let skill_path: Option<String> = self.db.with_conn(|c| {
            Ok(c.query_row(
                "SELECT skill_path FROM skills WHERE qualified_name=?1",
                params![qualified_name],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
        })?;
        let Some(sp) = skill_path else {
            return Ok(None);
        };
        let Some(base_dir) = std::path::Path::new(&sp).parent() else {
            return Ok(None);
        };
        let Ok(canon_base) = std::fs::canonicalize(base_dir) else {
            return Ok(None);
        };
        let target = base_dir.join(candidate);
        if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
            return Ok(None);
        }
        let Ok(canon_target) = std::fs::canonicalize(&target) else {
            return Ok(None);
        };
        if !canon_target.starts_with(&canon_base) || !canon_target.is_file() {
            return Ok(None);
        }
        Ok(Some(std::fs::read(canon_target)?))
    }

    pub fn read_skill_file(&self, qualified_name: &str, rel_path: &str) -> Result<Option<String>> {
        let Some(bytes) = self.read_skill_file_bytes(qualified_name, rel_path)? else {
            return Ok(None);
        };
        Ok(String::from_utf8(bytes).ok())
    }

    /// Returns aggregate catalog statistics and top skills.
    pub fn get_stats(&self) -> Result<SkillStatsResponse> {
        self.db.with_conn(|c| {
            let (total_skills, available_skills, total_invocations): (i64, i64, i64) = c.query_row(
                "SELECT COUNT(*),
                        COALESCE(SUM(CASE WHEN available = 1 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(usage_count), 0)
                 FROM skills",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let total_owners: i64 =
                c.query_row("SELECT COUNT(DISTINCT owner) FROM skills", [], |r| r.get(0))?;
            let total_categories: i64 = c.query_row(
                "SELECT COUNT(DISTINCT category) FROM skills WHERE category IS NOT NULL",
                [],
                |r| r.get(0),
            )?;
            let total_tags: i64 =
                c.query_row("SELECT COUNT(DISTINCT tag) FROM skill_tags", [], |r| r.get(0))?;

            let mut stmt = c.prepare(
                "SELECT qualified_name, name, owner, usage_count
                 FROM skills
                 ORDER BY usage_count DESC, name_lower ASC, qualified_name ASC
                 LIMIT 10",
            )?;
            let top_rows = stmt.query_map([], |r| {
                Ok(TopSkillStat {
                    qualified_name: r.get(0)?,
                    name: r.get(1)?,
                    owner: r.get(2)?,
                    usage_count: r.get::<_, i64>(3)?.max(0) as u64,
                })
            })?;
            let mut top_skills = Vec::new();
            for r in top_rows {
                top_skills.push(r?);
            }

            let freshness = Database::read_freshness_conn(c)?;
            let total = total_skills.max(0) as usize;
            let avail = available_skills.max(0) as usize;

            Ok(SkillStatsResponse {
                total_skills: total,
                available_skills: avail,
                unavailable_skills: total.saturating_sub(avail),
                total_owners: total_owners.max(0) as usize,
                total_categories: total_categories.max(0) as usize,
                total_tags: total_tags.max(0) as usize,
                total_invocations: total_invocations.max(0) as u64,
                top_skills,
                freshness,
            })
        })
    }

    /// Returns distinct catalog owners ordered deterministically (`skill_count DESC, owner ASC`).
    pub fn list_owners(&self) -> Result<SkillOwnersResponse> {
        self.db.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT owner,
                        COUNT(*) AS skill_count,
                        COALESCE(SUM(CASE WHEN available = 1 THEN 1 ELSE 0 END), 0) AS avail_count,
                        COALESCE(SUM(usage_count), 0) AS total_usage
                 FROM skills
                 GROUP BY owner
                 ORDER BY skill_count DESC, owner ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(OwnerSummary {
                    owner: r.get(0)?,
                    skill_count: r.get::<_, i64>(1)?.max(0) as usize,
                    available_count: r.get::<_, i64>(2)?.max(0) as usize,
                    total_usage: r.get::<_, i64>(3)?.max(0) as u64,
                })
            })?;
            let mut owners = Vec::new();
            for r in rows {
                owners.push(r?);
            }
            let total_owners = owners.len();
            let freshness = Database::read_freshness_conn(c)?;
            Ok(SkillOwnersResponse {
                owners,
                total_owners,
                freshness,
            })
        })
    }

    /// Batch-reads metadata for 1–100 exact qualified names.
    /// Deduplicates entries preserving order, returns `ok`/`missing`/`unavailable`,
    /// includes freshness, and omits skill files and analytics data.
    pub fn batch_metadata(
        &self,
        names: Vec<String>,
    ) -> std::result::Result<BatchMetadataResponse, ValidationError> {
        let requested_count = names.len();
        if requested_count == 0 || requested_count > 100 {
            return Err(ValidationError::BadRequest(format!(
                "Batch metadata requires 1-100 qualified names; received {requested_count}"
            )));
        }

        let mut seen = HashSet::with_capacity(requested_count);
        let mut unique_names = Vec::with_capacity(requested_count);
        for raw in names {
            let trimmed = raw.trim().to_string();
            if seen.insert(trimmed.clone()) {
                unique_names.push(trimmed);
            }
        }
        let unique_count = unique_names.len();

        let response = self.db.with_conn(|c| {
            let mut items = Vec::with_capacity(unique_count);
            for qname in &unique_names {
                if qname.is_empty() {
                    items.push(BatchMetadataItem {
                        qualified_name: qname.clone(),
                        status: "missing".into(),
                        metadata: None,
                    });
                    continue;
                }

                let row = c
                    .query_row(
                        "SELECT qualified_name, name, owner, description, category,
                                version, license, plugin_id, source, source_url, available,
                                requires_plugins, requires_tools, homepage_url, pinned_commit
                         FROM skills WHERE qualified_name=?1",
                        params![qname],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, Option<String>>(4)?,
                                r.get::<_, Option<String>>(5)?,
                                r.get::<_, Option<String>>(6)?,
                                r.get::<_, Option<String>>(7)?,
                                r.get::<_, String>(8)?,
                                r.get::<_, Option<String>>(9)?,
                                r.get::<_, i64>(10)? != 0,
                                r.get::<_, Option<String>>(11)?,
                                r.get::<_, Option<String>>(12)?,
                                r.get::<_, Option<String>>(13)?,
                                r.get::<_, Option<String>>(14)?,
                            ))
                        },
                    )
                    .optional()?;

                match row {
                    None => items.push(BatchMetadataItem {
                        qualified_name: qname.clone(),
                        status: "missing".into(),
                        metadata: None,
                    }),
                    Some((
                        qualified_name,
                        name,
                        owner,
                        description,
                        category,
                        version,
                        license,
                        plugin_id,
                        source,
                        source_url,
                        available,
                        requires_plugins_raw,
                        requires_tools_raw,
                        homepage_url,
                        pinned_commit,
                    )) => {
                        let tags = Database::get_skill_tags(c, &qualified_name)?;
                        let status = if available { "ok" } else { "unavailable" }.to_string();
                        items.push(BatchMetadataItem {
                            qualified_name: qualified_name.clone(),
                            status,
                            metadata: Some(BatchSkillMetadata {
                                qualified_name,
                                name,
                                owner,
                                description,
                                category,
                                tags,
                                version,
                                license,
                                plugin_id,
                                source,
                                source_url,
                                available,
                                requires_plugins: parse_json_string_vec(requires_plugins_raw),
                                requires_tools: parse_json_string_vec(requires_tools_raw),
                                homepage_url,
                                pinned_commit,
                            }),
                        });
                    }
                }
            }

            let freshness = Database::read_freshness_conn(c)?;
            Ok(BatchMetadataResponse {
                items,
                requested_count,
                unique_count,
                freshness,
            })
        })?;

        Ok(response)
    }

    /// Computes tag, category, uncategorized, and owner facet counts across the
    /// FULL filtered catalog (never paginated). Repeated tags use OR semantics;
    /// all other filters intersect (AND).
    pub fn get_facets(&self, filter: &SkillFilter) -> Result<SkillFacetsResponse> {
        let (where_sql, bind_vals) = build_filter_where(filter);

        self.db.with_conn(|c| {
            let match_sql = format!(
                "SELECT s.qualified_name, s.category, s.owner
                 FROM skills s
                 WHERE {where_sql}"
            );
            let mut stmt = c.prepare(&match_sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(bind_vals.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;

            let mut matched_qnames = Vec::new();
            let mut cat_counts: BTreeMap<String, usize> = BTreeMap::new();
            let mut owner_counts: BTreeMap<String, usize> = BTreeMap::new();
            let mut uncategorized_count = 0usize;

            for r in rows {
                let (qname, category, owner) = r?;
                matched_qnames.push(qname);
                match category.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(cat) => *cat_counts.entry(cat.to_string()).or_insert(0) += 1,
                    None => uncategorized_count += 1,
                }
                *owner_counts.entry(owner).or_insert(0) += 1;
            }

            let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
            if !matched_qnames.is_empty() {
                let tag_sql = format!(
                    "SELECT st.tag, COUNT(DISTINCT st.qualified_name)
                     FROM skill_tags st
                     JOIN skills s ON s.qualified_name = st.qualified_name
                     WHERE {where_sql}
                     GROUP BY st.tag"
                );
                let mut tstmt = c.prepare(&tag_sql)?;
                let trows = tstmt.query_map(rusqlite::params_from_iter(bind_vals.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
                })?;
                for tr in trows {
                    let (tag, count) = tr?;
                    tag_counts.insert(tag, count);
                }
            }

            let freshness = Database::read_freshness_conn(c)?;

            Ok(SkillFacetsResponse {
                total_matching: matched_qnames.len(),
                tags: sort_facets(tag_counts),
                categories: sort_facets(cat_counts),
                uncategorized_count,
                owners: sort_facets(owner_counts),
                freshness,
            })
        })
    }
}

fn sort_facets(map: BTreeMap<String, usize>) -> Vec<FacetCount> {
    let mut out: Vec<FacetCount> = map
        .into_iter()
        .map(|(name, count)| FacetCount { name, count })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Shared WHERE builder used identically by `list_skills` and `get_facets`.
/// Repeated `tags` use OR semantics; all other filters intersect with AND.
fn build_filter_where(filter: &SkillFilter) -> (String, Vec<SqlValue>) {
    let mut clauses = vec!["1=1".to_string()];
    let mut vals: Vec<SqlValue> = Vec::new();

    const MAX_SEARCH_TOKENS: usize = 16;
    const MAX_FILTER_TAGS: usize = 64;

    if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if q.chars().count() > 512 {
            clauses.push("0=1".to_string());
            return (clauses.join(" AND "), vals);
        }
        for tok in q.split_whitespace().take(MAX_SEARCH_TOKENS) {
            let escaped = tok
                .to_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped}%");
            clauses.push(
                "(LOWER(s.qualified_name) LIKE ? ESCAPE '\\' OR s.name_lower LIKE ? ESCAPE '\\' OR LOWER(s.description) LIKE ? ESCAPE '\\' OR LOWER(s.owner) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(s.category, '')) LIKE ? ESCAPE '\\' OR EXISTS (SELECT 1 FROM skill_tags qt WHERE qt.qualified_name = s.qualified_name AND qt.tag LIKE ? ESCAPE '\\'))"
                    .to_string(),
            );
            for _ in 0..6 {
                vals.push(SqlValue::Text(pattern.clone()));
            }
        }
    }

    let mut seen_tags = HashSet::new();
    let norm_tags: Vec<String> = filter
        .tags
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty() && seen_tags.insert(t.clone()))
        .take(MAX_FILTER_TAGS)
        .collect();
    if !norm_tags.is_empty() {
        let placeholders = std::iter::repeat_n("?", norm_tags.len())
            .collect::<Vec<_>>()
            .join(",");
        clauses.push(format!(
            "EXISTS (SELECT 1 FROM skill_tags st WHERE st.qualified_name = s.qualified_name AND st.tag IN ({placeholders}))"
        ));
        for t in norm_tags {
            vals.push(SqlValue::Text(t));
        }
    }

    if let Some(cat) = filter
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if cat == UNCATEGORIZED_FILTER {
            clauses.push("s.category IS NULL".to_string());
        } else {
            clauses.push("LOWER(s.category) = LOWER(?)".to_string());
            vals.push(SqlValue::Text(cat.to_string()));
        }
    }

    if let Some(owner) = filter
        .owner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        clauses.push("LOWER(s.owner) = LOWER(?)".to_string());
        vals.push(SqlValue::Text(owner.to_string()));
    }

    if let Some(plugin) = filter
        .plugin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        clauses.push("s.plugin_id = ?".to_string());
        vals.push(SqlValue::Text(plugin.to_string()));
    }

    if let Some(source) = filter
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        clauses.push("s.source = ?".to_string());
        vals.push(SqlValue::Text(source.to_string()));
    }

    if filter.available_only == Some(true) {
        clauses.push("s.available = 1".to_string());
    }

    (clauses.join(" AND "), vals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use waystone_core::{SkillFileEntry, SkillIndexEntry};

    fn seed_catalog() -> SkillCatalog {
        let db = Database::open_in_memory().unwrap();
        let entries = vec![
            SkillIndexEntry {
                qualified_name: "alice/alpha".into(),
                name: "shared".into(),
                owner: "alice".into(),
                description: "Rust debugging playbook".into(),
                category: Some("dev".into()),
                tags: vec!["rust".into(), "debug".into()],
                version: Some("1.0".into()),
                license: Some("MIT".into()),
                plugin_id: Some("filesystem".into()),
                source: "local".into(),
                source_url: None,
                etag: None,
                skill_path: None,
                inline_content: Some("# Alpha".into()),
                available: true,
                files: vec![SkillFileEntry {
                    rel_path: "scripts/check.py".into(),
                    size_bytes: 42,
                    sha256: "abc".into(),
                }],
                requires_plugins: vec![],
                requires_tools: vec![],
                homepage_url: None,
                pinned_commit: None,
            },
            SkillIndexEntry {
                qualified_name: "bob/beta".into(),
                name: "shared".into(),
                owner: "bob".into(),
                description: "GitHub PR triage".into(),
                category: Some("vcs".into()),
                tags: vec!["git".into(), "github".into()],
                version: Some("1.0".into()),
                license: None,
                plugin_id: Some("github".into()),
                source: "plugin".into(),
                source_url: None,
                etag: None,
                skill_path: None,
                inline_content: Some("# Beta".into()),
                available: false,
                files: vec![],
                requires_plugins: vec![],
                requires_tools: vec![],
                homepage_url: None,
                pinned_commit: None,
            },
            SkillIndexEntry {
                qualified_name: "alice/gamma".into(),
                name: "zeta".into(),
                owner: "alice".into(),
                description: "Uncategorized rust helper".into(),
                category: None,
                tags: vec!["rust".into()],
                version: None,
                license: None,
                plugin_id: None,
                source: "local".into(),
                source_url: None,
                etag: None,
                skill_path: None,
                inline_content: Some("# Gamma".into()),
                available: true,
                files: vec![],
                requires_plugins: vec![],
                requires_tools: vec![],
                homepage_url: None,
                pinned_commit: None,
            },
            SkillIndexEntry {
                qualified_name: "carol/delta".into(),
                name: "alpha".into(),
                owner: "carol".into(),
                description: "Uncategorized git helper".into(),
                category: None,
                tags: vec!["git".into()],
                version: None,
                license: None,
                plugin_id: None,
                source: "local".into(),
                source_url: None,
                etag: None,
                skill_path: None,
                inline_content: Some("# Delta".into()),
                available: true,
                files: vec![],
                requires_plugins: vec![],
                requires_tools: vec![],
                homepage_url: None,
                pinned_commit: None,
            },
        ];
        for e in &entries {
            db.upsert_skill(e).unwrap();
        }
        db.bump_catalog_revision(Some(2)).unwrap();
        SkillCatalog::new(db)
    }

    #[test]
    fn filtering_before_pagination_and_deterministic_tie_breaking() {
        let cat = seed_catalog();
        // Both alice/alpha and bob/beta share name "shared". Tie must break by qualified_name ASC.
        let res = cat
            .list_skills(&SkillListQuery {
                filter: SkillFilter {
                    tags: vec!["rust".into(), "git".into()],
                    ..Default::default()
                },
                sort: SortBy::Name,
                order: Some(SortOrder::Asc),
                page: 1,
                page_size: 2,
            })
            .unwrap();
        assert_eq!(res.total, 4);
        assert_eq!(res.items.len(), 2);
        assert!(res.has_more);
        assert_eq!(res.items[0].qualified_name, "carol/delta");
        assert_eq!(res.items[1].qualified_name, "alice/alpha");

        // Page 2 gets bob/beta (still "shared", after alice/alpha) then alice/gamma ("zeta")
        let page2 = cat
            .list_skills(&SkillListQuery {
                filter: SkillFilter {
                    tags: vec!["rust".into(), "git".into()],
                    ..Default::default()
                },
                sort: SortBy::Name,
                order: Some(SortOrder::Asc),
                page: 2,
                page_size: 2,
            })
            .unwrap();
        assert_eq!(page2.items[0].qualified_name, "bob/beta");
        assert_eq!(page2.items[1].qualified_name, "alice/gamma");
        assert!(!page2.has_more);
    }

    #[test]
    fn facets_use_or_tags_intersected_with_other_filters_across_full_catalog() {
        let cat = seed_catalog();
        // Repeated tags "rust" OR "git", intersected with owner="alice"
        let facets = cat
            .get_facets(&SkillFilter {
                tags: vec!["rust".into(), "git".into()],
                owner: Some("alice".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(facets.total_matching, 2);
        assert_eq!(facets.uncategorized_count, 1);
        assert_eq!(facets.categories, vec![FacetCount { name: "dev".into(), count: 1 }]);
        assert_eq!(
            facets.tags,
            vec![
                FacetCount { name: "rust".into(), count: 2 },
                FacetCount { name: "debug".into(), count: 1 },
            ]
        );
    }

    #[test]
    fn batch_metadata_validates_deduplicates_and_omits_files_and_usage() {
        let cat = seed_catalog();
        assert!(cat.batch_metadata(vec![]).is_err());
        assert!(cat.batch_metadata((0..101).map(|i| format!("o/s{i}")).collect()).is_err());

        // Increment usage on alice/alpha first
        let detail = cat.get_skill("alice/alpha", true, true).unwrap().unwrap();
        assert_eq!(detail.usage_count, 1);
        assert_eq!(detail.files.len(), 1);

        let batch = cat
            .batch_metadata(vec![
                "alice/alpha".into(),
                "alice/alpha".into(),
                "bob/beta".into(),
                "nobody/missing".into(),
            ])
            .unwrap();
        assert_eq!(batch.requested_count, 4);
        assert_eq!(batch.unique_count, 3);
        assert_eq!(batch.items[0].status, "ok");
        assert_eq!(batch.items[1].status, "unavailable");
        assert_eq!(batch.items[2].status, "missing");

        // Verify JSON serialization omits files and analytics fields
        let json_val = serde_json::to_value(&batch).unwrap();
        let meta_obj = json_val["items"][0]["metadata"].as_object().unwrap();
        assert!(!meta_obj.contains_key("files"));
        assert!(!meta_obj.contains_key("usage_count"));
        assert!(!meta_obj.contains_key("last_used_at"));
        assert!(!meta_obj.contains_key("content"));
    }

    #[test]
    fn owners_and_stats_return_expected_counts() {
        let cat = seed_catalog();
        let _ = cat.get_skill("alice/alpha", false, true).unwrap();
        let owners = cat.list_owners().unwrap();
        assert_eq!(owners.total_owners, 3);
        assert_eq!(owners.owners[0].owner, "alice");
        assert_eq!(owners.owners[0].skill_count, 2);
        assert_eq!(owners.owners[0].total_usage, 1);

        let stats = cat.get_stats().unwrap();
        assert_eq!(stats.total_skills, 4);
        assert_eq!(stats.available_skills, 3);
        assert_eq!(stats.unavailable_skills, 1);
        assert_eq!(stats.total_invocations, 1);
    }

    #[test]
    fn tokenized_search_matches_non_contiguous_words_across_fields_and_facets() {
        let cat = seed_catalog();

        let hits = cat
            .list_skills(&SkillListQuery {
                filter: SkillFilter {
                    q: Some("rust playbook".into()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.total, 1);
        assert_eq!(hits.items[0].qualified_name, "alice/alpha");

        let tag_owner = cat
            .list_skills(&SkillListQuery {
                filter: SkillFilter {
                    q: Some("alice debug".into()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        assert_eq!(tag_owner.total, 1);
        assert_eq!(tag_owner.items[0].qualified_name, "alice/alpha");

        let facets = cat
            .get_facets(&SkillFilter {
                q: Some("alice debug".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(facets.total_matching, 1);

        let none = cat
            .list_skills(&SkillListQuery {
                filter: SkillFilter {
                    q: Some("rust nonexistent".into()),
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        assert_eq!(none.total, 0);
    }

    #[test]
    fn resolve_qualified_name_handles_exact_short_ambiguous_and_missing() {
        let cat = seed_catalog();
        assert_eq!(
            cat.resolve_qualified_name("alice/alpha").unwrap(),
            SkillResolution::Found("alice/alpha".into())
        );
        assert_eq!(
            cat.resolve_qualified_name("ALICE/GAMMA").unwrap(),
            SkillResolution::Found("alice/gamma".into())
        );
        assert_eq!(
            cat.resolve_qualified_name("zeta").unwrap(),
            SkillResolution::Found("alice/gamma".into())
        );
        assert_eq!(
            cat.resolve_qualified_name("shared").unwrap(),
            SkillResolution::Ambiguous(vec!["alice/alpha".into(), "bob/beta".into()])
        );
        assert_eq!(
            cat.resolve_qualified_name("missing-skill").unwrap(),
            SkillResolution::NotFound
        );
    }

    #[test]
    fn read_skill_file_rejects_traversal_and_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join("demo");
        let refs_dir = skill_dir.join("references");
        std::fs::create_dir_all(&refs_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "---\nname: demo\n---\n# Demo\n").unwrap();
        std::fs::write(refs_dir.join("guide.md"), "safe content").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "top secret").unwrap();

        let db = Database::open_in_memory().unwrap();
        let entry = crate::parse_skill_dir(&skill_dir, "local", "local").unwrap();
        let qname = entry.qualified_name.clone();
        db.upsert_skill(&entry).unwrap();

        let cat = SkillCatalog::new(db);
        assert_eq!(
            cat.read_skill_file(&qname, "references/guide.md")
                .unwrap()
                .as_deref(),
            Some("safe content")
        );
        assert_eq!(cat.read_skill_file(&qname, "../outside.txt").unwrap(), None);
        assert_eq!(
            cat.read_skill_file(&qname, "C:\\Windows\\win.ini").unwrap(),
            None
        );
        assert_eq!(cat.read_skill_file(&qname, "/etc/passwd").unwrap(), None);
        assert_eq!(cat.read_skill_file(&qname, "").unwrap(), None);
    }

    #[test]
    fn persisted_extra_metadata_columns_round_trip_in_list_get_and_batch() {
        let db = Database::open_in_memory().unwrap();
        let entry = SkillIndexEntry {
            qualified_name: "acme/full-meta".into(),
            name: "full-meta".into(),
            owner: "acme".into(),
            description: "Skill with full metadata".into(),
            category: Some("dev".into()),
            tags: vec!["meta".into()],
            version: Some("2.0".into()),
            license: Some("MIT".into()),
            plugin_id: Some("github".into()),
            requires_plugins: vec!["github".into(), "linear".into()],
            requires_tools: vec!["github__create_issue".into()],
            source: "local".into(),
            source_url: Some("https://example.com/SKILL.md".into()),
            homepage_url: Some("https://acme.example.com/skills/full-meta".into()),
            pinned_commit: Some("abc123def456".into()),
            etag: None,
            skill_path: None,
            inline_content: Some("# Full Meta".into()),
            available: true,
            files: vec![],
        };
        db.upsert_skill(&entry).unwrap();
        let cat = SkillCatalog::new(db);

        let listed = cat.list_skills(&SkillListQuery::default()).unwrap();
        assert_eq!(listed.items.len(), 1);
        assert_eq!(listed.items[0].requires_plugins, vec!["github", "linear"]);
        assert_eq!(listed.items[0].requires_tools, vec!["github__create_issue"]);
        assert_eq!(
            listed.items[0].homepage_url.as_deref(),
            Some("https://acme.example.com/skills/full-meta")
        );
        assert_eq!(listed.items[0].pinned_commit.as_deref(), Some("abc123def456"));

        let detail = cat.get_skill("acme/full-meta", true, false).unwrap().unwrap();
        assert_eq!(detail.requires_plugins, vec!["github", "linear"]);
        assert_eq!(detail.requires_tools, vec!["github__create_issue"]);
        assert_eq!(
            detail.homepage_url.as_deref(),
            Some("https://acme.example.com/skills/full-meta")
        );
        assert_eq!(detail.pinned_commit.as_deref(), Some("abc123def456"));

        let batch = cat.batch_metadata(vec!["acme/full-meta".into()]).unwrap();
        let meta = batch.items[0].metadata.as_ref().unwrap();
        assert_eq!(meta.requires_plugins, vec!["github", "linear"]);
        assert_eq!(meta.requires_tools, vec!["github__create_issue"]);
        assert_eq!(
            meta.homepage_url.as_deref(),
            Some("https://acme.example.com/skills/full-meta")
        );
        assert_eq!(meta.pinned_commit.as_deref(), Some("abc123def456"));
    }

    #[test]
    fn list_skills_handles_huge_page_offset_and_many_tokens_and_tags() {
        let cat = seed_catalog();
        // Huge page number must not wrap offset as negative i64 and return rows
        let empty = cat
            .list_skills(&SkillListQuery {
                page: usize::MAX,
                page_size: 20,
                ..Default::default()
            })
            .unwrap();
        assert!(empty.items.is_empty());
        assert_eq!(empty.total, 4);
        assert!(!empty.has_more);

        // Many search tokens & many tags should be capped safely without hitting SQLite limits
        let many_tags: Vec<String> = (0..1000).map(|i| format!("tag{i}")).collect();
        let many_tokens = (0..100).map(|i| format!("t{i}")).collect::<Vec<_>>().join(" ");
        let res = cat
            .list_skills(&SkillListQuery {
                filter: SkillFilter {
                    q: Some(many_tokens),
                    tags: many_tags,
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        assert_eq!(res.total, 0);
    }
}
