use anyhow::Result;
use chrono::Utc;
use serde_json::{json, Value};
use waystone_skills::{SkillFilter, SkillListQuery, SkillResolution, SortBy};


use super::search_tools::truncate_description;
use super::*;
impl McpGateway {
    pub(super) fn list_active_skills_for_rpc(&self) -> waystone_skills::SkillListResponse {
        self.skills
            .list_skills(&SkillListQuery {
                filter: SkillFilter {
                    available_only: Some(true),
                    ..Default::default()
                },
                page: 1,
                page_size: 100,
                ..Default::default()
            })
            .unwrap_or_else(|_| waystone_skills::SkillListResponse {
                items: vec![],
                total: 0,
                page: 1,
                page_size: 100,
                has_more: false,
                freshness: waystone_core::CatalogFreshness {
                    indexed_at: Utc::now().to_rfc3339(),
                    catalog_revision: 1,
                    stale: false,
                    sources_count: 0,
                },
            })
    }

    pub(super) fn read_skill_resource_uri(&self, uri: &str) -> Result<Value> {
        let trimmed = uri.trim();
        if trimmed.is_empty()
            || trimmed.contains('\0')
            || trimmed.contains("..")
            || (trimmed.contains("://") && !trimmed.starts_with("skill://"))
        {
            return Err(anyhow::anyhow!(
                "Skill resource not found (expected a valid `skill://` URI)."
            ));
        }
        let stripped = trimmed.strip_prefix("skill://").unwrap_or(trimmed);
        let base_qname = stripped.strip_suffix("/SKILL.md").unwrap_or(stripped);

        if let Ok(SkillResolution::Found(resolved)) = self.skills.resolve_qualified_name(base_qname) {
            return match self.skills.get_skill(&resolved, true, true) {
                Ok(Some(detail)) => Ok(json!({
                    "contents": [{
                        "uri": format!("skill://{}", detail.qualified_name),
                        "mimeType": "text/markdown",
                        "text": detail.content.unwrap_or_default()
                    }]
                })),
                Ok(None) => Err(anyhow::anyhow!("Skill resource not found: {base_qname}")),
                Err(e) => Err(e),
            };
        }

        // Check supporting file URI pattern: `skill://<owner>/<name>/<rel_path>`
        let parts: Vec<&str> = stripped.splitn(3, '/').collect();
        if parts.len() == 3 {
            let candidate_qname = format!("{}/{}", parts[0], parts[1]);
            let rel_path = parts[2];
            if let Ok(SkillResolution::Found(resolved)) =
                self.skills.resolve_qualified_name(&candidate_qname)
            {
                if let Some(text) = self.skills.read_skill_file(&resolved, rel_path)? {
                    return Ok(json!({
                        "contents": [{
                            "uri": format!("skill://{resolved}/{rel_path}"),
                            "mimeType": "text/plain",
                            "text": text
                        }]
                    }));
                }
            }
        }

        match self.skills.resolve_qualified_name(base_qname) {
            Ok(SkillResolution::Ambiguous(cands)) => Err(anyhow::anyhow!(
                "Skill resource `{base_qname}` is ambiguous: {}",
                cands.join(", ")
            )),
            _ => Err(anyhow::anyhow!("Skill resource not found: {base_qname}")),
        }
    }

    pub(crate) fn handle_skill_search(&self, args: &Value, default_limit: usize) -> std::result::Result<Value, String> {
        let query_str = args
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let category = args
            .get("category")
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        let owner = args
            .get("owner")
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        let plugin = match args.get("plugin").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => {
                let Some(s) = v.as_str() else {
                    return Err("Invalid argument `plugin`: expected string".into());
                };
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_ascii_lowercase())
                }
            }
        };
        let sort = match args.get("sort").and_then(|v| v.as_str()) {
            Some("usage") => SortBy::Usage,
            _ => SortBy::Name,
        };
        let available_only = match args.get("available_only").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => {
                let Some(b) = v.as_bool() else {
                    return Err("Invalid argument `available_only`: expected boolean".into());
                };
                Some(b)
            }
        };
        let page = match args.get("page").filter(|v| !v.is_null()) {
            None => 1usize,
            Some(v) => {
                let Some(p) = v.as_i64() else {
                    return Err("Invalid argument `page`: expected integer >= 1".into());
                };
                if p < 1 {
                    return Err("Invalid argument `page`: must be >= 1".into());
                }
                p as usize
            }
        };
        let limit = match args
            .get("skill_limit")
            .or_else(|| args.get("limit"))
            .filter(|v| !v.is_null())
        {
            None => default_limit,
            Some(v) => {
                let Some(n) = v.as_i64() else {
                    return Err(
                        "Invalid argument `limit`: expected integer between 1 and 50".into(),
                    );
                };
                if !(1..=50).contains(&n) {
                    return Err(format!(
                        "Invalid argument `limit`: {n} is out of range (expected integer between 1 and 50). Enabled plugins: {}",
                        self.enabled_plugin_ids().join(", ")
                    ));
                }
                n as usize
            }
        };

        let filter = SkillFilter {
            q: query_str,
            tags,
            category,
            owner,
            plugin,
            source: None,
            available_only,
        };
        let list_q = SkillListQuery {
            filter: filter.clone(),
            sort,
            order: None,
            page,
            page_size: limit,
        };

        match self.skills.list_skills(&list_q) {
            Ok(list) => {
                let compact_skills: Vec<Value> = list
                    .items
                    .into_iter()
                    .map(|s| {
                        json!({
                            "qualified_name": s.qualified_name,
                            "description": truncate_description(&s.description, 160),
                        })
                    })
                    .collect();
                Ok(json!({
                    "skills": compact_skills,
                    "total": list.total,
                    "page": list.page,
                    "page_size": list.page_size,
                    "has_more": list.has_more,
                }))
            }
            Err(e) => Err(e.to_string()),
        }
    }

}

pub(super) fn strip_frontmatter_body(md: &str) -> &str {
    let trimmed = md.trim_start_matches('\u{feff}');
    let rest = if let Some(r) = trimmed.strip_prefix("---\r\n") {
        r
    } else if let Some(r) = trimmed.strip_prefix("---\n") {
        r
    } else {
        return trimmed.trim();
    };
    let end = rest
        .find("\n---\r\n")
        .map(|i| i + 5)
        .or_else(|| rest.find("\n---\n").map(|i| i + 4))
        .or_else(|| rest.find("\r\n---\r\n").map(|i| i + 6))
        .or_else(|| rest.find("\r\n---\n").map(|i| i + 5));
    match end {
        Some(offset) => {
            let body = rest[offset..].trim();
            if body.is_empty() {
                trimmed.trim()
            } else {
                body
            }
        }
        None => trimmed.trim(),
    }
}

