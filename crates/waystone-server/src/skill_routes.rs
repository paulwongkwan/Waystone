use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use waystone_core::waystone_data_dir;
use waystone_skills::{
    add_or_sync_skill_link_with_token, update_all_linked_skills_with_token,
    update_single_skill_with_token, SkillFilter, SkillListQuery, SortBy, SortOrder, ValidationError,
};

use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/skills", get(list_skills_handler))
        .route("/api/skills/stats", get(stats_handler))
        .route("/api/skills/owners", get(owners_handler))
        .route("/api/skills/metadata", post(batch_metadata_handler))
        .route("/api/skills/facets", get(facets_handler))
        .route("/api/skills/links", post(add_skill_link_handler))
        .route("/api/skills/update", post(update_skills_handler))
        .route(
            "/api/skills/{*qualifiedName}",
            get(get_skill_handler).delete(delete_skill_handler),
        )
}

fn parse_filter_and_query(raw: Option<&str>) -> (SkillListQuery, bool) {
    let mut query = SkillListQuery::default();
    let mut include_content = false;
    let Some(qs) = raw else {
        return (query, include_content);
    };

    for (k, v) in url::form_urlencoded::parse(qs.as_bytes()) {
        let key = k.as_ref();
        let val = v.trim();
        match key {
            "q" | "query" if !val.is_empty() => query.filter.q = Some(val.to_string()),
            "tag" | "tags" if !val.is_empty() => query.filter.tags.push(val.to_string()),
            "category" if !val.is_empty() => query.filter.category = Some(val.to_string()),
            "owner" if !val.is_empty() => query.filter.owner = Some(val.to_string()),
            "plugin" if !val.is_empty() => query.filter.plugin = Some(val.to_string()),
            "source" if !val.is_empty() => query.filter.source = Some(val.to_string()),
            "available" | "available_only" => {
                if let Ok(b) = val.parse::<bool>() {
                    query.filter.available_only = Some(b);
                }
            }
            "sort" => {
                if val.eq_ignore_ascii_case("usage") {
                    query.sort = SortBy::Usage;
                } else if val.eq_ignore_ascii_case("name") {
                    query.sort = SortBy::Name;
                }
            }
            "order" => {
                if val.eq_ignore_ascii_case("asc") {
                    query.order = Some(SortOrder::Asc);
                } else if val.eq_ignore_ascii_case("desc") {
                    query.order = Some(SortOrder::Desc);
                }
            }
            "page" => {
                if let Ok(p) = val.parse::<usize>() {
                    query.page = p.max(1);
                }
            }
            "page_size" | "limit" | "per_page" => {
                if let Ok(ps) = val.parse::<usize>() {
                    query.page_size = ps.clamp(1, 100);
                }
            }
            "include_content" => {
                if let Ok(b) = val.parse::<bool>() {
                    include_content = b;
                }
            }
            _ => {}
        }
    }

    (query, include_content)
}

async fn list_skills_handler(
    State(state): State<AppState>,
    RawQuery(raw): RawQuery,
) -> Response {
    let (query, _) = parse_filter_and_query(raw.as_deref());
    match state.gateway.skills().list_skills(&query) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn get_skill_handler(
    State(state): State<AppState>,
    Path(raw_qname): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    let (_, include_content) = parse_filter_and_query(raw.as_deref());
    let qname = raw_qname.trim_start_matches('/').to_string();

    match state.gateway.skills().get_skill(&qname, include_content, false) {
        Ok(Some(detail)) => (StatusCode::OK, Json(detail)).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("Skill `{qname}` not found") })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn stats_handler(State(state): State<AppState>) -> Response {
    match state.gateway.skills().get_stats() {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn owners_handler(State(state): State<AppState>) -> Response {
    match state.gateway.skills().list_owners() {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct BatchMetadataRequest {
    #[serde(alias = "qualifiedNames", alias = "names")]
    qualified_names: Vec<String>,
}

async fn batch_metadata_handler(
    State(state): State<AppState>,
    Json(req): Json<BatchMetadataRequest>,
) -> Response {
    match state.gateway.skills().batch_metadata(req.qualified_names) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(ValidationError::BadRequest(msg)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": msg })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn facets_handler(
    State(state): State<AppState>,
    RawQuery(raw): RawQuery,
) -> Response {
    let (query, _) = parse_filter_and_query(raw.as_deref());
    let filter: SkillFilter = query.filter;
    match state.gateway.skills().get_facets(&filter) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct AddSkillLinkRequest {
    url: String,
}

async fn add_skill_link_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AddSkillLinkRequest>,
) -> Response {
    if !crate::mcp_routes::is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }
    let url = req.url.trim().to_string();
    if url.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Skill link `url` cannot be empty" })),
        )
            .into_response();
    }
    let Ok(parsed_url) = url::Url::parse(&url) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid skill link URL" })),
        )
            .into_response();
    };
    if !matches!(parsed_url.scheme(), "http" | "https") || parsed_url.host_str().is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Skill link URL must use http:// or https:// with a valid host" })),
        )
            .into_response();
    }

    let gh_tok = state.gateway.github_token();
    match add_or_sync_skill_link_with_token(state.gateway.db(), &url, gh_tok.as_deref()).await {
        Ok(report) => {
            let _ = state.gateway.update_config(|cfg| {
                if !cfg.linked_skill_urls.iter().any(|u| u.eq_ignore_ascii_case(&url)) {
                    cfg.linked_skill_urls.push(url.clone());
                }
            });
            let _ = state
                .gateway
                .db()
                .apply_skill_overrides(&state.gateway.config_snapshot().skill_overrides);
            (StatusCode::OK, Json(report)).into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct UpdateSkillsRequest {
    #[serde(alias = "qualifiedName")]
    qualified_name: Option<String>,
}

async fn update_skills_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<UpdateSkillsRequest>>,
) -> Response {
    if !crate::mcp_routes::is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }
    let qname = body
        .and_then(|b| b.0.qualified_name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let gh_tok = state.gateway.github_token();
    if let Some(name) = qname {
        match update_single_skill_with_token(state.gateway.db(), &name, gh_tok.as_deref()).await {
            Ok(res) => {
                let _ = state
                    .gateway
                    .db()
                    .apply_skill_overrides(&state.gateway.config_snapshot().skill_overrides);
                (StatusCode::OK, Json(res)).into_response()
            }
            Err(err) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response(),
        }
    } else {
        let links = state.gateway.config_snapshot().linked_skill_urls;
        match update_all_linked_skills_with_token(
            state.gateway.db(),
            &links,
            gh_tok.as_deref(),
        )
        .await
        {
            Ok(res) => {
                let _ = state
                    .gateway
                    .db()
                    .apply_skill_overrides(&state.gateway.config_snapshot().skill_overrides);
                (StatusCode::OK, Json(res)).into_response()
            }
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response(),
        }
    }
}

async fn delete_skill_handler(
    State(state): State<AppState>,
    Path(raw_qname): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !crate::mcp_routes::is_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Forbidden Origin").into_response();
    }
    let qname = raw_qname.trim_start_matches('/').to_string();

    let detail = match state.gateway.skills().get_skill(&qname, false, false) {
        Ok(Some(d)) => d,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": format!("Skill `{qname}` not found") })),
            )
                .into_response();
        }
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response();
        }
    };

    if !(detail.source.starts_with("link") || detail.source.starts_with("import:")) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Bundled or local watched skill `{}` cannot be deleted via API", detail.qualified_name) })),
        )
            .into_response();
    }

    if let Some(ref sp) = detail.skill_path {
        let linked_root = waystone_data_dir().join("linked-skills");
        if let (Ok(canon_root), Some(parent)) = (
            std::fs::canonicalize(&linked_root),
            std::path::Path::new(sp).parent(),
        ) {
            if let Ok(canon_parent) = std::fs::canonicalize(parent) {
                if canon_parent.starts_with(&canon_root) && canon_parent != canon_root {
                    let _ = std::fs::remove_dir_all(canon_parent);
                }
            }
        }
    }

    if let Err(err) = state.gateway.db().delete_skill(&detail.qualified_name) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response();
    }

    let remove_url = detail.source_url.as_ref().and_then(|src_url| {
        let still_used = state
            .gateway
            .db()
            .list_linked_skills()
            .map(|items| {
                items
                    .iter()
                    .any(|item| item.source_url.eq_ignore_ascii_case(src_url))
            })
            .unwrap_or(false);
        if still_used {
            None
        } else {
            Some(src_url.clone())
        }
    });
    if let Err(err) = state.gateway.update_config(|cfg| {
        cfg.skill_overrides.remove(&detail.qualified_name);
        if let Some(ref src_url) = remove_url {
            cfg.linked_skill_urls
                .retain(|u| !u.eq_ignore_ascii_case(src_url));
        }
    }) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response();
    }

    let freshness = state.gateway.db().bump_catalog_revision(None).ok();
    (
        StatusCode::OK,
        Json(json!({
            "deleted": true,
            "qualified_name": detail.qualified_name,
            "freshness": freshness
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tokio::sync::broadcast;
    use tower::ServiceExt;
    use waystone_core::{AppConfig, Database, SecretVault};
    use waystone_mcp::McpGateway;

    use crate::build_router;

    fn test_router_with_gw() -> (Router, Arc<McpGateway>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let vault = SecretVault::open_path(dir.path().join("secrets.bin")).unwrap();
        let gw = McpGateway::new(db, AppConfig::default(), vault).unwrap();
        let (tx, _) = broadcast::channel(8);
        let (show_tx, _) = broadcast::channel(8);
        let app = build_router(AppState::new(Arc::clone(&gw), tx, show_tx));
        (app, gw, dir)
    }

    #[tokio::test]
    async fn skill_api_routes_all_work_without_collision() {
        let (app, gw, _dir) = test_router_with_gw();

        for (qname, tag) in [("acme/alpha-skill", "alpha"), ("acme/beta-skill", "beta")] {
            gw.db()
                .upsert_skill(&waystone_core::SkillIndexEntry {
                    qualified_name: qname.into(),
                    name: qname.split('/').nth(1).unwrap().into(),
                    owner: "acme".into(),
                    description: format!("Skill for {tag}"),
                    category: None,
                    tags: vec![tag.into()],
                    version: None,
                    license: None,
                    plugin_id: None,
                    source: "local".into(),
                    source_url: None,
                    etag: None,
                    skill_path: None,
                    inline_content: Some(format!("# {qname}")),
                    available: true,
                    files: vec![],
                    requires_plugins: vec![],
                    requires_tools: vec![],
                    homepage_url: None,
                    pinned_commit: None,
                })
                .unwrap();
        }

        // 1. GET /api/skills with repeated tags (OR semantics)
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/skills?tag=alpha&tag=beta&sort=name&page=1&page_size=5")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let list_json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(list_json["total"].as_u64().unwrap(), 2);

        // 2. GET /api/skills/{qualifiedName}
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/skills/stripe/stripe-best-practices?include_content=true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // 3. GET /api/skills/stats
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/skills/stats")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // 4. GET /api/skills/owners
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/skills/owners")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // 5. POST /api/skills/metadata (valid & invalid)
        let bad_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/skills/metadata")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"qualified_names":[]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        let good_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/skills/metadata")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"qualified_names":["stripe/stripe-best-practices","stripe/stripe-best-practices","missing/one"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(good_resp.status(), StatusCode::OK);

        // 6. GET /api/skills/facets
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/skills/facets?tag=alpha&tag=beta")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let fbody = resp.into_body().collect().await.unwrap().to_bytes();
        let fjson: serde_json::Value = serde_json::from_slice(&fbody).unwrap();
        assert_eq!(fjson["total_matching"].as_u64().unwrap(), 2);

        // 7. POST /api/skills/links validates empty url and does not collide with {*qualifiedName}
        let empty_link = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/skills/links")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"url":""}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(empty_link.status(), StatusCode::BAD_REQUEST);

        // 8. DELETE /api/skills/{qualifiedName} rejects bundled skills and deletes imported/linked ones
        let del_bundled = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/skills/stripe/stripe-best-practices")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_bundled.status(), StatusCode::BAD_REQUEST);

        gw.db()
            .upsert_skill(&waystone_core::SkillIndexEntry {
                qualified_name: "acme/temp-skill".into(),
                name: "temp-skill".into(),
                owner: "acme".into(),
                description: "Temporary imported skill".into(),
                category: None,
                tags: vec![],
                version: None,
                license: None,
                plugin_id: None,
                source: "import:catalog.json".into(),
                source_url: None,
                etag: None,
                skill_path: None,
                inline_content: Some("# Temp".into()),
                available: true,
                files: vec![],
                requires_plugins: vec![],
                requires_tools: vec![],
                homepage_url: None,
                pinned_commit: None,
            })
            .unwrap();
        let del_imported = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/skills/acme/temp-skill")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_imported.status(), StatusCode::OK);
        assert!(gw
            .skills()
            .get_skill("acme/temp-skill", false, false)
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn get_skill_does_not_double_percent_decode_path() {
        let (app, gw, _dir) = test_router_with_gw();
        gw.db()
            .upsert_skill(&waystone_core::SkillIndexEntry {
                qualified_name: "acme/literal%20name".into(),
                name: "literal%20name".into(),
                owner: "acme".into(),
                description: "Literal percent skill".into(),
                category: None,
                tags: vec![],
                version: None,
                license: None,
                plugin_id: None,
                source: "local".into(),
                source_url: None,
                etag: None,
                skill_path: None,
                inline_content: Some("# Percent".into()),
                available: true,
                files: vec![],
                requires_plugins: vec![],
                requires_tools: vec![],
                homepage_url: None,
                pinned_commit: None,
            })
            .unwrap();

        // Single-encoded %2520 decodes via Axum Path<String> to literal "%20" (not double-decoded to " ")
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/skills/acme/literal%2520name")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
