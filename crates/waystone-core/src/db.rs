use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::config::waystone_data_dir;
use crate::models::{
    AuditLogEntry, CatalogFreshness, SkillFileEntry, SkillIndexEntry, ToolAnnotations, ToolRecord,
};

static AUDIT_WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);
const SQLITE_IN_CHUNK_SIZE: usize = 500;

fn dedup_strings(items: &[String]) -> Vec<&str> {
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item.as_str()) {
            out.push(item.as_str());
        }
    }
    out
}

fn populate_temp_keep_ids(tx: &rusqlite::Transaction<'_>, ids: &[String]) -> Result<()> {
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS _ws_keep_ids (id TEXT PRIMARY KEY);
         DELETE FROM _ws_keep_ids;",
    )?;
    let mut insert = tx.prepare("INSERT OR IGNORE INTO _ws_keep_ids(id) VALUES (?1)")?;
    for id in ids {
        insert.execute(params![id])?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct SkillLinkInfo {
    pub source_url: Option<String>,
    pub etag: Option<String>,
    pub skill_path: Option<String>,
    pub plugin_id: Option<String>,
    pub available: bool,
}

#[derive(Debug, Clone)]
pub struct LinkedSkillRecord {
    pub qualified_name: String,
    pub source_url: String,
    pub etag: Option<String>,
    pub plugin_id: Option<String>,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillProjectionRecord {
    pub qualified_name: String,
    pub target: String,
    pub projected_path: String,
    pub projected_hash: String,
    pub updated_at: String,
}

/// Thread-safe embedded SQLite wrapper configured for ultra-low RAM (2 MB cache cap).
#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
    in_memory: bool,
}

impl Database {
    pub fn open_default() -> Result<Self> {
        let path = waystone_data_dir().join("waystone.db");
        Self::open_path(&path)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_conn(conn, true)
    }

    pub fn open_path(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("Failed to open SQLite database at {}", path.display()))?;
        Self::init_conn(conn, false)
    }

    /// True for throw-away in-memory databases (tests); such gateways must never write the
    /// user's real config file.
    pub fn is_in_memory(&self) -> bool {
        self.in_memory
    }

    fn init_conn(conn: Connection, in_memory: bool) -> Result<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;
            PRAGMA cache_size = -2000;
            PRAGMA temp_store = FILE;
            PRAGMA mmap_size = 0;
            PRAGMA foreign_keys = ON;
            ",
        )?;

        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS tools_cache (
                qualified_name TEXT PRIMARY KEY,
                plugin_id TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                description TEXT NOT NULL,
                input_schema TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_tools_plugin ON tools_cache(plugin_id);

            CREATE TABLE IF NOT EXISTS skills (
                qualified_name TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                name_lower TEXT NOT NULL,
                owner TEXT NOT NULL,
                description TEXT NOT NULL,
                category TEXT,
                version TEXT,
                license TEXT,
                plugin_id TEXT,
                source TEXT NOT NULL,
                source_url TEXT,
                etag TEXT,
                skill_path TEXT,
                inline_content TEXT,
                available INTEGER NOT NULL DEFAULT 1,
                usage_count INTEGER NOT NULL DEFAULT 0,
                last_used_at TEXT,
                last_synced_at TEXT,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_skills_name_lower ON skills(name_lower, qualified_name);
            CREATE INDEX IF NOT EXISTS idx_skills_usage ON skills(usage_count DESC, name_lower ASC, qualified_name ASC);
            CREATE INDEX IF NOT EXISTS idx_skills_owner ON skills(owner);
            CREATE INDEX IF NOT EXISTS idx_skills_category ON skills(category);
            CREATE INDEX IF NOT EXISTS idx_skills_plugin ON skills(plugin_id);

            CREATE TABLE IF NOT EXISTS skill_tags (
                qualified_name TEXT NOT NULL,
                tag TEXT NOT NULL,
                PRIMARY KEY (qualified_name, tag),
                FOREIGN KEY (qualified_name) REFERENCES skills(qualified_name) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_skill_tags_tag ON skill_tags(tag);

            CREATE TABLE IF NOT EXISTS skill_files (
                qualified_name TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                sha256 TEXT NOT NULL,
                PRIMARY KEY (qualified_name, rel_path),
                FOREIGN KEY (qualified_name) REFERENCES skills(qualified_name) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS skill_projections (
                qualified_name TEXT NOT NULL,
                target TEXT NOT NULL,
                projected_path TEXT NOT NULL,
                projected_hash TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (qualified_name, target),
                FOREIGN KEY (qualified_name) REFERENCES skills(qualified_name) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS catalog_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS audit_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts TEXT NOT NULL,
                kind TEXT NOT NULL,
                target TEXT NOT NULL,
                plugin_id TEXT,
                duration_ms INTEGER NOT NULL,
                ok INTEGER NOT NULL,
                message TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_audit_logs_plugin_id ON audit_logs(plugin_id, id DESC);
            ",
        )?;

        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            in_memory,
        };
        db.migrate_skills_link_columns()?;
        db.migrate_tool_and_skill_extra_columns()?;
        db.ensure_catalog_meta_defaults()?;
        Ok(db)
    }

    fn migrate_tool_and_skill_extra_columns(&self) -> Result<()> {
        self.with_conn(|c| {
            for sql in [
                "ALTER TABLE tools_cache ADD COLUMN annotations_json TEXT",
                "ALTER TABLE skills ADD COLUMN requires_plugins TEXT",
                "ALTER TABLE skills ADD COLUMN requires_tools TEXT",
                "ALTER TABLE skills ADD COLUMN homepage_url TEXT",
                "ALTER TABLE skills ADD COLUMN pinned_commit TEXT",
            ] {
                if let Err(err) = c.execute(sql, []) {
                    let msg = err.to_string().to_lowercase();
                    if !msg.contains("duplicate column") {
                        return Err(err.into());
                    }
                }
            }
            Ok(())
        })
    }

    fn migrate_skills_link_columns(&self) -> Result<()> {
        self.with_conn(|c| {
            for col_def in [
                "source_url TEXT",
                "etag TEXT",
                "last_synced_at TEXT",
            ] {
                let sql = format!("ALTER TABLE skills ADD COLUMN {col_def}");
                if let Err(err) = c.execute(&sql, []) {
                    let msg = err.to_string().to_lowercase();
                    if !msg.contains("duplicate column") {
                        return Err(err.into());
                    }
                }
            }
            Ok(())
        })
    }

    pub fn with_conn<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        let guard = self.conn.lock().map_err(|_| anyhow::anyhow!("DB mutex poisoned"))?;
        f(&guard)
    }

    pub fn with_conn_mut<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T>,
    {
        let mut guard = self.conn.lock().map_err(|_| anyhow::anyhow!("DB mutex poisoned"))?;
        f(&mut guard)
    }

    fn ensure_catalog_meta_defaults(&self) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        self.with_conn(|c| {
            c.execute(
                "INSERT OR IGNORE INTO catalog_meta(key, value) VALUES ('catalog_revision', '1')",
                [],
            )?;
            c.execute(
                "INSERT OR IGNORE INTO catalog_meta(key, value) VALUES ('indexed_at', ?1)",
                params![now],
            )?;
            c.execute(
                "INSERT OR IGNORE INTO catalog_meta(key, value) VALUES ('sources_count', '0')",
                [],
            )?;
            c.execute(
                "INSERT OR IGNORE INTO catalog_meta(key, value) VALUES ('stale', '0')",
                [],
            )?;
            Ok(())
        })
    }

    pub fn bump_catalog_revision(&self, sources_count: Option<usize>) -> Result<CatalogFreshness> {
        let now = Utc::now().to_rfc3339();
        self.with_conn(|c| {
            let rev: u64 = c
                .query_row(
                    "SELECT value FROM catalog_meta WHERE key='catalog_revision'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
                + 1;
            c.execute(
                "INSERT OR REPLACE INTO catalog_meta(key, value) VALUES ('catalog_revision', ?1)",
                params![rev.to_string()],
            )?;
            c.execute(
                "INSERT OR REPLACE INTO catalog_meta(key, value) VALUES ('indexed_at', ?1)",
                params![now],
            )?;
            c.execute(
                "INSERT OR REPLACE INTO catalog_meta(key, value) VALUES ('stale', '0')",
                [],
            )?;
            if let Some(sc) = sources_count {
                c.execute(
                    "INSERT OR REPLACE INTO catalog_meta(key, value) VALUES ('sources_count', ?1)",
                    params![sc.to_string()],
                )?;
            }
            Self::read_freshness_conn(c)
        })
    }

    pub fn set_catalog_stale(&self, stale: bool) -> Result<()> {
        self.with_conn(|c| {
            c.execute(
                "INSERT OR REPLACE INTO catalog_meta(key, value) VALUES ('stale', ?1)",
                params![if stale { "1" } else { "0" }],
            )?;
            Ok(())
        })
    }

    pub fn get_freshness(&self) -> Result<CatalogFreshness> {
        self.with_conn(Self::read_freshness_conn)
    }

    pub fn read_freshness_conn(c: &Connection) -> Result<CatalogFreshness> {
        let get = |k: &str| -> Result<Option<String>> {
            Ok(c.query_row(
                "SELECT value FROM catalog_meta WHERE key=?1",
                params![k],
                |r| r.get(0),
            )
            .optional()?)
        };
        let indexed_at = get("indexed_at")?.unwrap_or_else(|| Utc::now().to_rfc3339());
        let catalog_revision = get("catalog_revision")?
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        let sources_count = get("sources_count")?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let stale = get("stale")?.map(|s| s == "1").unwrap_or(false);
        Ok(CatalogFreshness {
            indexed_at,
            catalog_revision,
            stale,
            sources_count,
        })
    }

    pub fn replace_plugin_tools(&self, plugin_id: &str, tools: &[ToolRecord]) -> Result<()> {
        self.with_conn_mut(|c| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM tools_cache WHERE plugin_id=?1", params![plugin_id])?;
            for t in tools {
                let schema_str = serde_json::to_string(&t.input_schema)?;
                let ann_str = t
                    .annotations
                    .as_ref()
                    .and_then(|a| serde_json::to_string(a).ok());
                tx.execute(
                    "INSERT OR REPLACE INTO tools_cache
                     (qualified_name, plugin_id, tool_name, description, input_schema, annotations_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        t.qualified_name,
                        t.plugin_id,
                        t.tool_name,
                        t.description,
                        schema_str,
                        ann_str,
                        t.updated_at
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn prune_removed_plugin_tools(&self, active_plugin_ids: &[String]) -> Result<usize> {
        self.with_conn_mut(|c| {
            if active_plugin_ids.is_empty() {
                return Ok(c.execute("DELETE FROM tools_cache", [])?);
            }
            if active_plugin_ids.len() <= SQLITE_IN_CHUNK_SIZE {
                let placeholders = std::iter::repeat_n("?", active_plugin_ids.len())
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!("DELETE FROM tools_cache WHERE plugin_id NOT IN ({placeholders})");
                return Ok(c.execute(&sql, rusqlite::params_from_iter(active_plugin_ids.iter()))?);
            }
            let tx = c.transaction()?;
            populate_temp_keep_ids(&tx, active_plugin_ids)?;
            let rows = tx.execute(
                "DELETE FROM tools_cache WHERE plugin_id NOT IN (SELECT id FROM _ws_keep_ids)",
                [],
            )?;
            tx.execute("DELETE FROM _ws_keep_ids", [])?;
            tx.commit()?;
            Ok(rows)
        })
    }

    pub fn list_tools_for_plugins(&self, enabled_plugins: &[String]) -> Result<Vec<ToolRecord>> {
        if enabled_plugins.is_empty() {
            return Ok(Vec::new());
        }
        let unique = dedup_strings(enabled_plugins);
        self.with_conn(|c| {
            let mut out = Vec::new();
            for chunk in unique.chunks(SQLITE_IN_CHUNK_SIZE) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!(
                    "SELECT qualified_name, plugin_id, tool_name, description, input_schema, annotations_json, updated_at
                     FROM tools_cache WHERE plugin_id IN ({placeholders})
                     ORDER BY qualified_name ASC"
                );
                let mut stmt = c.prepare(&sql)?;
                let params_iter = rusqlite::params_from_iter(chunk.iter().copied());
                let rows = stmt.query_map(params_iter, |row| {
                    let schema_str: String = row.get(4)?;
                    let schema = serde_json::from_str(&schema_str)
                        .unwrap_or_else(|_| serde_json::json!({"type": "object"}));
                    let ann_str: Option<String> = row.get(5)?;
                    let annotations = ann_str
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<ToolAnnotations>(s).ok());
                    Ok(ToolRecord {
                        qualified_name: row.get(0)?,
                        plugin_id: row.get(1)?,
                        tool_name: row.get(2)?,
                        description: row.get(3)?,
                        input_schema: schema,
                        annotations,
                        updated_at: row.get(6)?,
                    })
                })?;
                for r in rows {
                    out.push(r?);
                }
            }
            if unique.len() > SQLITE_IN_CHUNK_SIZE {
                out.sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
            }
            Ok(out)
        })
    }

    pub fn get_tool_by_qualified_name(&self, qname: &str) -> Result<Option<ToolRecord>> {
        self.with_conn(|c| {
            Ok(c.query_row(
                "SELECT qualified_name, plugin_id, tool_name, description, input_schema, annotations_json, updated_at
                 FROM tools_cache WHERE qualified_name=?1",
                params![qname],
                |row| {
                    let schema_str: String = row.get(4)?;
                    let schema = serde_json::from_str(&schema_str)
                        .unwrap_or_else(|_| serde_json::json!({"type": "object"}));
                    let ann_str: Option<String> = row.get(5)?;
                    let annotations = ann_str
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<ToolAnnotations>(s).ok());
                    Ok(ToolRecord {
                        qualified_name: row.get(0)?,
                        plugin_id: row.get(1)?,
                        tool_name: row.get(2)?,
                        description: row.get(3)?,
                        input_schema: schema,
                        annotations,
                        updated_at: row.get(6)?,
                    })
                },
            )
            .optional()?)
        })
    }

    pub fn count_tools_by_plugin(&self) -> Result<HashMap<String, usize>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare("SELECT plugin_id, COUNT(*) FROM tools_cache GROUP BY plugin_id")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            let mut map = HashMap::new();
            for row in rows {
                let (pid, cnt) = row?;
                map.insert(pid, cnt.max(0) as usize);
            }
            Ok(map)
        })
    }

    pub fn count_tools_for_plugins(&self, enabled_plugins: &[String]) -> Result<usize> {
        if enabled_plugins.is_empty() {
            return Ok(0);
        }
        let unique = dedup_strings(enabled_plugins);
        self.with_conn(|c| {
            let mut total = 0usize;
            for chunk in unique.chunks(SQLITE_IN_CHUNK_SIZE) {
                let placeholders = std::iter::repeat_n("?", chunk.len())
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!(
                    "SELECT COUNT(*) FROM tools_cache WHERE plugin_id IN ({placeholders})"
                );
                let mut stmt = c.prepare(&sql)?;
                let count: i64 =
                    stmt.query_row(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                        r.get(0)
                    })?;
                total += count.max(0) as usize;
            }
            Ok(total)
        })
    }

    pub fn upsert_skill(&self, entry: &SkillIndexEntry) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let name_lower = entry.name.to_lowercase();
        let cat = entry
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        self.with_conn_mut(|c| {
            let tx = c.transaction()?;
            let synced_at = entry
                .source_url
                .as_ref()
                .map(|_| now.clone());
            let req_plugins_json = serde_json::to_string(&entry.requires_plugins).unwrap_or_else(|_| "[]".into());
            let req_tools_json = serde_json::to_string(&entry.requires_tools).unwrap_or_else(|_| "[]".into());
            tx.execute(
                "INSERT INTO skills (
                    qualified_name, name, name_lower, owner, description, category,
                    version, license, plugin_id, source, source_url, etag, skill_path,
                    inline_content, available, usage_count, last_used_at, last_synced_at, updated_at,
                    requires_plugins, requires_tools, homepage_url, pinned_commit
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 0, NULL, ?16, ?17, ?18, ?19, ?20, ?21)
                ON CONFLICT(qualified_name) DO UPDATE SET
                    name = excluded.name,
                    name_lower = excluded.name_lower,
                    owner = excluded.owner,
                    description = excluded.description,
                    category = excluded.category,
                    version = excluded.version,
                    license = excluded.license,
                    plugin_id = excluded.plugin_id,
                    source = excluded.source,
                    source_url = COALESCE(excluded.source_url, skills.source_url),
                    etag = COALESCE(excluded.etag, skills.etag),
                    skill_path = excluded.skill_path,
                    inline_content = excluded.inline_content,
                    last_synced_at = COALESCE(excluded.last_synced_at, skills.last_synced_at),
                    updated_at = excluded.updated_at,
                    requires_plugins = excluded.requires_plugins,
                    requires_tools = excluded.requires_tools,
                    homepage_url = COALESCE(excluded.homepage_url, skills.homepage_url),
                    pinned_commit = COALESCE(excluded.pinned_commit, skills.pinned_commit)",
                params![
                    entry.qualified_name,
                    entry.name,
                    name_lower,
                    entry.owner,
                    entry.description,
                    cat,
                    entry.version,
                    entry.license,
                    entry.plugin_id,
                    entry.source,
                    entry.source_url,
                    entry.etag,
                    entry.skill_path,
                    entry.inline_content,
                    if entry.available { 1 } else { 0 },
                    synced_at,
                    now,
                    req_plugins_json,
                    req_tools_json,
                    entry.homepage_url,
                    entry.pinned_commit,
                ],
            )?;

            tx.execute(
                "DELETE FROM skill_tags WHERE qualified_name=?1",
                params![entry.qualified_name],
            )?;
            for tag in &entry.tags {
                let norm = tag.trim().to_lowercase();
                if !norm.is_empty() {
                    tx.execute(
                        "INSERT OR IGNORE INTO skill_tags(qualified_name, tag) VALUES (?1, ?2)",
                        params![entry.qualified_name, norm],
                    )?;
                }
            }

            tx.execute(
                "DELETE FROM skill_files WHERE qualified_name=?1",
                params![entry.qualified_name],
            )?;
            for f in &entry.files {
                tx.execute(
                    "INSERT OR REPLACE INTO skill_files(qualified_name, rel_path, size_bytes, sha256)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![entry.qualified_name, f.rel_path, f.size_bytes as i64, f.sha256],
                )?;
            }

            tx.commit()?;
            Ok(())
        })
    }

    pub fn remove_skills_by_source_not_in(
        &self,
        source: &str,
        keep_qnames: &[String],
    ) -> Result<()> {
        self.with_conn_mut(|c| {
            let tx = c.transaction()?;
            if keep_qnames.is_empty() {
                tx.execute("DELETE FROM skills WHERE source=?1", params![source])?;
            } else if keep_qnames.len() <= SQLITE_IN_CHUNK_SIZE {
                let placeholders = std::iter::repeat_n("?", keep_qnames.len())
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = format!(
                    "DELETE FROM skills WHERE source=? AND qualified_name NOT IN ({placeholders})"
                );
                let mut all_params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(1 + keep_qnames.len());
                all_params.push(&source);
                for q in keep_qnames {
                    all_params.push(q);
                }
                tx.execute(&sql, all_params.as_slice())?;
            } else {
                populate_temp_keep_ids(&tx, keep_qnames)?;
                tx.execute(
                    "DELETE FROM skills WHERE source=?1 AND qualified_name NOT IN (SELECT id FROM _ws_keep_ids)",
                    params![source],
                )?;
                tx.execute("DELETE FROM _ws_keep_ids", [])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Deletes a skill and its associated tags and file entries by `qualified_name`.
    pub fn delete_skill(&self, qname: &str) -> Result<bool> {
        self.with_conn_mut(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "DELETE FROM skill_tags WHERE qualified_name=?1",
                params![qname],
            )?;
            tx.execute(
                "DELETE FROM skill_files WHERE qualified_name=?1",
                params![qname],
            )?;
            let rows = tx.execute("DELETE FROM skills WHERE qualified_name=?1", params![qname])?;
            tx.commit()?;
            Ok(rows > 0)
        })
    }

    pub fn set_plugin_skills_availability(&self, plugin_id: &str, available: bool) -> Result<()> {
        self.with_conn(|c| {
            c.execute(
                "UPDATE skills SET available=?1 WHERE plugin_id=?2",
                params![if available { 1 } else { 0 }, plugin_id],
            )?;
            Ok(())
        })
    }

    pub fn prune_legacy_waystone_skills(&self) -> Result<usize> {
        self.with_conn_mut(|c| {
            let tx = c.transaction()?;
            let rows = tx.execute(
                "DELETE FROM skills
                 WHERE LOWER(COALESCE(source_url, '')) LIKE '%paulwongkwan/waystone%'
                    OR (owner = 'waystone' AND source IN ('plugin:bundled', 'plugin:external'))",
                [],
            )?;
            tx.commit()?;
            Ok(rows)
        })
    }

    pub fn set_skill_available(&self, qualified_name: &str, available: bool) -> Result<bool> {
        let now = Utc::now().to_rfc3339();
        self.with_conn(|c| {
            let rows = c.execute(
                "UPDATE skills SET available=?1, updated_at=?2 WHERE qualified_name=?3",
                params![if available { 1 } else { 0 }, now, qualified_name],
            )?;
            Ok(rows > 0)
        })
    }

    pub fn apply_skill_overrides(
        &self,
        overrides: &std::collections::BTreeMap<String, bool>,
    ) -> Result<usize> {
        if overrides.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        self.with_conn_mut(|c| {
            let tx = c.transaction()?;
            let mut updated = 0usize;
            for (qname, enabled) in overrides {
                updated += tx.execute(
                    "UPDATE skills SET available=?1, updated_at=?2 WHERE qualified_name=?3",
                    params![if *enabled { 1 } else { 0 }, now, qname],
                )?;
            }
            tx.commit()?;
            Ok(updated)
        })
    }

    /// Like [`apply_skill_overrides`], but a `true` override only takes effect for skills that
    /// are not owned by a plugin, or whose plugin is currently enabled.
    pub fn apply_skill_overrides_for_enabled_plugins(
        &self,
        overrides: &std::collections::BTreeMap<String, bool>,
        enabled_plugin_ids: &[String],
    ) -> Result<usize> {
        if overrides.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        self.with_conn_mut(|c| {
            let tx = c.transaction()?;
            let mut updated = 0usize;
            for (qname, enabled) in overrides {
                if *enabled {
                    let plugin_id: Option<Option<String>> = tx
                        .query_row(
                            "SELECT plugin_id FROM skills WHERE qualified_name=?1",
                            params![qname],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if let Some(Some(pid)) = plugin_id {
                        if !enabled_plugin_ids.contains(&pid) {
                            continue;
                        }
                    }
                }
                updated += tx.execute(
                    "UPDATE skills SET available=?1, updated_at=?2 WHERE qualified_name=?3",
                    params![if *enabled { 1 } else { 0 }, now, qname],
                )?;
            }
            tx.commit()?;
            Ok(updated)
        })
    }

    /// One-time migration: switches off bundled-plugin and watched-folder skills that the user never
    /// explicitly enabled. Linked/imported skills (added by the user) are left alone.
    pub fn disable_skills_without_true_override(
        &self,
        overrides: &std::collections::BTreeMap<String, bool>,
    ) -> Result<Vec<String>> {
        self.with_conn_mut(|c| {
            let tx = c.transaction()?;
            let targets: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT qualified_name FROM skills
                     WHERE available=1 AND (source LIKE 'plugin:%' OR source LIKE 'dir:%')",
                )?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                let mut v = Vec::new();
                for r in rows {
                    v.push(r?);
                }
                v
            };
            let mut changed = Vec::new();
            for q in targets {
                if overrides.get(&q) == Some(&true) {
                    continue;
                }
                tx.execute("UPDATE skills SET available=0 WHERE qualified_name=?1", params![q])?;
                changed.push(q);
            }
            tx.commit()?;
            Ok(changed)
        })
    }

    pub fn list_plugin_skill_qnames(&self, plugin_id: &str) -> Result<Vec<String>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT qualified_name FROM skills WHERE plugin_id=?1 ORDER BY qualified_name ASC",
            )?;
            let rows = stmt.query_map(params![plugin_id], |r| r.get(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    pub fn upsert_skill_projection(&self, rec: &SkillProjectionRecord) -> Result<()> {
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO skill_projections(qualified_name, target, projected_path, projected_hash, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(qualified_name, target) DO UPDATE SET
                     projected_path = excluded.projected_path,
                     projected_hash = excluded.projected_hash,
                     updated_at = excluded.updated_at",
                params![
                    rec.qualified_name,
                    rec.target,
                    rec.projected_path,
                    rec.projected_hash,
                    rec.updated_at
                ],
            )?;
            Ok(())
        })
    }

    pub fn delete_skill_projection(&self, qualified_name: &str, target: &str) -> Result<bool> {
        self.with_conn(|c| {
            let rows = c.execute(
                "DELETE FROM skill_projections WHERE qualified_name=?1 AND target=?2",
                params![qualified_name, target],
            )?;
            Ok(rows > 0)
        })
    }

    pub fn list_skill_projections(&self, qualified_name: &str) -> Result<Vec<SkillProjectionRecord>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT qualified_name, target, projected_path, projected_hash, updated_at
                 FROM skill_projections
                 WHERE qualified_name=?1
                 ORDER BY target ASC",
            )?;
            let rows = stmt.query_map(params![qualified_name], |r| {
                Ok(SkillProjectionRecord {
                    qualified_name: r.get(0)?,
                    target: r.get(1)?,
                    projected_path: r.get(2)?,
                    projected_hash: r.get(3)?,
                    updated_at: r.get(4)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    pub fn get_skill_link_info(&self, qname: &str) -> Result<Option<SkillLinkInfo>> {
        self.with_conn(|c| {
            Ok(c.query_row(
                "SELECT source_url, etag, skill_path, plugin_id, available FROM skills WHERE qualified_name=?1",
                params![qname],
                |r| {
                    Ok(SkillLinkInfo {
                        source_url: r.get(0)?,
                        etag: r.get(1)?,
                        skill_path: r.get(2)?,
                        plugin_id: r.get(3)?,
                        available: r.get::<_, i64>(4)? != 0,
                    })
                },
            )
            .optional()?)
        })
    }

    pub fn list_linked_skills(&self) -> Result<Vec<LinkedSkillRecord>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT qualified_name, source_url, etag, plugin_id, available
                 FROM skills
                 WHERE source_url IS NOT NULL AND TRIM(source_url) != ''
                   AND source NOT LIKE 'plugin:%'
                 ORDER BY qualified_name ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(LinkedSkillRecord {
                    qualified_name: r.get(0)?,
                    source_url: r.get(1)?,
                    etag: r.get(2)?,
                    plugin_id: r.get(3)?,
                    available: r.get::<_, i64>(4)? != 0,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    pub fn touch_skill_synced(&self, qname: &str, etag: Option<&str>) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        self.with_conn(|c| {
            c.execute(
                "UPDATE skills SET last_synced_at=?1, etag=COALESCE(?2, etag) WHERE qualified_name=?3",
                params![now, etag, qname],
            )?;
            Ok(())
        })
    }

    pub fn get_skill_files(c: &Connection, qname: &str) -> Result<Vec<SkillFileEntry>> {
        let mut stmt = c.prepare(
            "SELECT rel_path, size_bytes, sha256 FROM skill_files
             WHERE qualified_name=?1 ORDER BY rel_path ASC",
        )?;
        let rows = stmt.query_map(params![qname], |r| {
            Ok(SkillFileEntry {
                rel_path: r.get(0)?,
                size_bytes: r.get::<_, i64>(1)?.max(0) as u64,
                sha256: r.get(2)?,
            })
        })?;
        let mut files = Vec::new();
        for r in rows {
            files.push(r?);
        }
        Ok(files)
    }

    pub fn get_skill_tags(c: &Connection, qname: &str) -> Result<Vec<String>> {
        let mut stmt =
            c.prepare("SELECT tag FROM skill_tags WHERE qualified_name=?1 ORDER BY tag ASC")?;
        let rows = stmt.query_map(params![qname], |r| r.get(0))?;
        let mut tags = Vec::new();
        for r in rows {
            tags.push(r?);
        }
        Ok(tags)
    }

    pub fn get_skill_tags_batch(
        c: &Connection,
        qnames: &[String],
    ) -> Result<HashMap<String, Vec<String>>> {
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        if qnames.is_empty() {
            return Ok(out);
        }
        let unique = dedup_strings(qnames);
        for chunk in unique.chunks(SQLITE_IN_CHUNK_SIZE) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT qualified_name, tag FROM skill_tags WHERE qualified_name IN ({placeholders}) ORDER BY tag ASC"
            );
            let mut stmt = c.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for r in rows {
                let (q, t) = r?;
                out.entry(q).or_default().push(t);
            }
        }
        Ok(out)
    }

    pub fn get_skill_files_batch(
        c: &Connection,
        qnames: &[String],
    ) -> Result<HashMap<String, Vec<SkillFileEntry>>> {
        let mut out: HashMap<String, Vec<SkillFileEntry>> = HashMap::new();
        if qnames.is_empty() {
            return Ok(out);
        }
        let unique = dedup_strings(qnames);
        for chunk in unique.chunks(SQLITE_IN_CHUNK_SIZE) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT qualified_name, rel_path, size_bytes, sha256 FROM skill_files WHERE qualified_name IN ({placeholders}) ORDER BY rel_path ASC"
            );
            let mut stmt = c.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    SkillFileEntry {
                        rel_path: r.get(1)?,
                        size_bytes: r.get::<_, i64>(2)?.max(0) as u64,
                        sha256: r.get(3)?,
                    },
                ))
            })?;
            for r in rows {
                let (q, f) = r?;
                out.entry(q).or_default().push(f);
            }
        }
        Ok(out)
    }

    pub fn log_audit(
        &self,
        kind: &str,
        target: &str,
        plugin_id: Option<&str>,
        duration_ms: i64,
        ok: bool,
        message: &str,
    ) -> Result<()> {
        self.log_audit_with_retention(kind, target, plugin_id, duration_ms, ok, message, 2000)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn log_audit_with_retention(
        &self,
        kind: &str,
        target: &str,
        plugin_id: Option<&str>,
        duration_ms: i64,
        ok: bool,
        message: &str,
        retention_limit: usize,
    ) -> Result<()> {
        if !ok {
            tracing::error!(
                target: "waystone_audit",
                kind = %kind,
                target_name = %target,
                plugin_id = plugin_id.unwrap_or(""),
                duration_ms,
                "{message}"
            );
        }
        let ts = Utc::now().to_rfc3339();
        let should_prune = AUDIT_WRITE_COUNTER
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(32);
        let limit = retention_limit.max(100).min(i64::MAX as usize) as i64;
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO audit_logs (ts, kind, target, plugin_id, duration_ms, ok, message)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    ts,
                    kind,
                    target,
                    plugin_id,
                    duration_ms,
                    if ok { 1 } else { 0 },
                    message
                ],
            )?;
            if should_prune {
                c.execute(
                    "DELETE FROM audit_logs WHERE id <= (SELECT id FROM audit_logs ORDER BY id DESC LIMIT 1 OFFSET ?1)",
                    params![limit],
                )?;
            }
            Ok(())
        })
    }

    pub fn recent_audit_logs(&self, limit: usize) -> Result<Vec<AuditLogEntry>> {
        let limit_i64 = limit.min(i64::MAX as usize) as i64;
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT id, ts, kind, target, plugin_id, duration_ms, ok, message
                 FROM audit_logs ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit_i64], |r| {
                Ok(AuditLogEntry {
                    id: r.get(0)?,
                    ts: r.get(1)?,
                    kind: r.get(2)?,
                    target: r.get(3)?,
                    plugin_id: r.get(4)?,
                    duration_ms: r.get(5)?,
                    ok: r.get::<_, i64>(6)? != 0,
                    message: r.get(7)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_cache_pragma_and_audit_cap() {
        let db = Database::open_in_memory().unwrap();
        let cache_size: i64 = db
            .with_conn(|c| Ok(c.query_row("PRAGMA cache_size", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(cache_size, -2000);

        db.log_audit("call_tool", "time__get_current_time", Some("time"), 2, true, "ok")
            .unwrap();
        let logs = db.recent_audit_logs(10).unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].target, "time__get_current_time");
    }

    #[test]
    fn upsert_skill_preserves_available_and_apply_overrides_updates_rows() {
        let db = Database::open_in_memory().unwrap();
        let make_entry = |qname: &str, desc: &str, available: bool, plugin_id: Option<&str>| {
            SkillIndexEntry {
                qualified_name: qname.to_string(),
                name: qname.rsplit('/').next().unwrap_or(qname).to_string(),
                owner: qname.split('/').next().unwrap_or("owner").to_string(),
                description: desc.to_string(),
                category: None,
                tags: vec![],
                version: None,
                license: None,
                plugin_id: plugin_id.map(ToString::to_string),
                source: "plugin:external".to_string(),
                source_url: None,
                etag: None,
                skill_path: None,
                inline_content: Some("# body".to_string()),
                available,
                files: vec![],
                ..Default::default()
            }
        };

        db.upsert_skill(&make_entry("stripe/best", "initial", true, Some("stripe")))
            .unwrap();
        db.upsert_skill(&make_entry("stripe/extra", "extra", false, Some("stripe")))
            .unwrap();
        db.upsert_skill(&make_entry("local/helper", "helper", true, None))
            .unwrap();

        // Explicitly disable `stripe/best`
        assert!(db.set_skill_available("stripe/best", false).unwrap());

        // Subsequent upsert with available=true must preserve available=false while updating metadata
        db.upsert_skill(&make_entry("stripe/best", "updated desc", true, Some("stripe")))
            .unwrap();
        let (avail_best, desc_best): (i64, String) = db
            .with_conn(|c| {
                Ok(c.query_row(
                    "SELECT available, description FROM skills WHERE qualified_name='stripe/best'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?)
            })
            .unwrap();
        assert_eq!(avail_best, 0);
        assert_eq!(desc_best, "updated desc");

        // apply_skill_overrides enforces true & false across rows
        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert("stripe/best".to_string(), true);
        overrides.insert("local/helper".to_string(), false);
        let changed = db.apply_skill_overrides(&overrides).unwrap();
        assert_eq!(changed, 2);

        let avail = |qname: &str| -> bool {
            db.with_conn(|c| {
                Ok(c.query_row(
                    "SELECT available FROM skills WHERE qualified_name=?1",
                    params![qname],
                    |r| r.get::<_, i64>(0),
                )? != 0)
            })
            .unwrap()
        };
        assert!(avail("stripe/best"));
        assert!(!avail("local/helper"));
        assert!(!avail("stripe/extra"));

        let stripe_qnames = db.list_plugin_skill_qnames("stripe").unwrap();
        assert_eq!(stripe_qnames, vec!["stripe/best", "stripe/extra"]);
    }

    fn test_entry(qname: &str, source: &str, url: Option<&str>, plugin: Option<&str>, available: bool) -> SkillIndexEntry {
        SkillIndexEntry {
            qualified_name: qname.to_string(),
            name: qname.rsplit('/').next().unwrap_or(qname).to_string(),
            owner: qname.split('/').next().unwrap_or("owner").to_string(),
            description: "d".to_string(),
            category: None,
            tags: vec![],
            version: None,
            license: None,
            plugin_id: plugin.map(ToString::to_string),
            source: source.to_string(),
            source_url: url.map(ToString::to_string),
            etag: None,
            skill_path: None,
            inline_content: Some("# body".to_string()),
            available,
            files: vec![],
            ..Default::default()
        }
    }

    #[test]
    fn linked_skills_exclude_bundled_plugin_skills() {
        let db = Database::open_in_memory().unwrap();
        db.upsert_skill(&test_entry("a/bundled", "plugin:external", Some("https://x/a"), Some("p1"), true)).unwrap();
        db.upsert_skill(&test_entry("b/linked", "link", Some("https://x/b"), None, true)).unwrap();
        let names: Vec<String> = db
            .list_linked_skills()
            .unwrap()
            .into_iter()
            .map(|r| r.qualified_name)
            .collect();
        assert_eq!(names, vec!["b/linked".to_string()]);
    }

    #[test]
    fn overrides_for_enabled_plugins_ignore_true_for_disabled_plugin_skills() {
        let db = Database::open_in_memory().unwrap();
        db.upsert_skill(&test_entry("a/one", "plugin:external", None, Some("p1"), false)).unwrap();
        db.upsert_skill(&test_entry("b/two", "dir:x", None, None, true)).unwrap();
        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert("a/one".to_string(), true);
        overrides.insert("b/two".to_string(), false);
        let avail = |q: &str| -> bool {
            db.with_conn(|c| {
                Ok(c.query_row(
                    "SELECT available FROM skills WHERE qualified_name=?1",
                    params![q],
                    |r| r.get::<_, i64>(0),
                )? != 0)
            })
            .unwrap()
        };
        db.apply_skill_overrides_for_enabled_plugins(&overrides, &[]).unwrap();
        assert!(!avail("a/one"));
        assert!(!avail("b/two"));
        db.apply_skill_overrides_for_enabled_plugins(&overrides, &["p1".to_string()]).unwrap();
        assert!(avail("a/one"));
    }

    #[test]
    fn default_off_migration_spares_user_enabled_and_linked_skills() {
        let db = Database::open_in_memory().unwrap();
        db.upsert_skill(&test_entry("a/bundled", "plugin:external", None, Some("p1"), true)).unwrap();
        db.upsert_skill(&test_entry("b/kept", "dir:x", None, None, true)).unwrap();
        db.upsert_skill(&test_entry("c/folder", "dir:x", None, None, true)).unwrap();
        db.upsert_skill(&test_entry("d/linked", "link", Some("https://x/d"), None, true)).unwrap();
        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert("b/kept".to_string(), true);
        let mut off = db.disable_skills_without_true_override(&overrides).unwrap();
        off.sort();
        assert_eq!(off, vec!["a/bundled".to_string(), "c/folder".to_string()]);
    }

    #[test]
    fn sqlite_configures_busy_timeout() {
        let db = Database::open_in_memory().unwrap();
        let timeout: i64 = db
            .with_conn(|c| Ok(c.query_row("PRAGMA busy_timeout;", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(timeout, 5000);
    }

    #[test]
    fn recent_audit_logs_clamps_usize_max_and_chunked_in_queries_handle_over_500_items() {
        let db = Database::open_in_memory().unwrap();
        db.log_audit("call_tool", "p0__t0", Some("p0"), 1, true, "ok")
            .unwrap();
        // Should not wrap to -1 or fail
        let logs = db.recent_audit_logs(usize::MAX).unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(db.recent_audit_logs(0).unwrap().len(), 0);

        // Insert > 500 plugins/tools and skills to exercise chunked IN / temp-table NOT IN paths.
        let mut plugin_ids = Vec::new();
        let mut qnames = Vec::new();
        for i in 0..605 {
            let pid = format!("p{i:04}");
            plugin_ids.push(pid.clone());
            db.replace_plugin_tools(
                &pid,
                &[ToolRecord {
                    plugin_id: pid.clone(),
                    tool_name: "ping".into(),
                    qualified_name: format!("{pid}__ping"),
                    description: "ping".into(),
                    input_schema: serde_json::json!({"type": "object"}),
                    annotations: None,
                    updated_at: "2026-01-01T00:00:00Z".into(),
                }],
            )
            .unwrap();
            let qname = format!("owner/skill-{i:04}");
            qnames.push(qname.clone());
            let mut entry = test_entry(&qname, "dir:big", None, None, true);
            entry.tags = vec![format!("t{}", i % 5)];
            entry.files = vec![SkillFileEntry {
                rel_path: "references/a.md".into(),
                size_bytes: 10,
                sha256: "abc".into(),
            }];
            db.upsert_skill(&entry).unwrap();
        }
        // Extra plugin & skill to be pruned
        db.replace_plugin_tools(
            "stale",
            &[ToolRecord {
                plugin_id: "stale".into(),
                tool_name: "old".into(),
                qualified_name: "stale__old".into(),
                description: "old".into(),
                input_schema: serde_json::json!({"type": "object"}),
                annotations: None,
                updated_at: "2026-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
        db.upsert_skill(&test_entry("owner/stale", "dir:big", None, None, true))
            .unwrap();

        // Include duplicate plugin ID to ensure dedup across chunks
        let mut query_pids = plugin_ids.clone();
        query_pids.push("p0000".into());
        assert_eq!(db.count_tools_for_plugins(&query_pids).unwrap(), 605);
        let tools = db.list_tools_for_plugins(&query_pids).unwrap();
        assert_eq!(tools.len(), 605);
        assert_eq!(tools[0].qualified_name, "p0000__ping");
        assert_eq!(tools[604].qualified_name, "p0604__ping");

        let pruned = db.prune_removed_plugin_tools(&plugin_ids).unwrap();
        assert_eq!(pruned, 1);

        db.remove_skills_by_source_not_in("dir:big", &qnames).unwrap();
        let remaining: i64 = db
            .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM skills", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(remaining, 605);

        let (tags_map, files_map) = db
            .with_conn(|c| {
                Ok((
                    Database::get_skill_tags_batch(c, &qnames)?,
                    Database::get_skill_files_batch(c, &qnames)?,
                ))
            })
            .unwrap();
        assert_eq!(tags_map.len(), 605);
        assert_eq!(files_map.len(), 605);
    }
}