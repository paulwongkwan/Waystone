use rand::RngCore;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::RwLock;
use std::time::{Duration, Instant};

use crate::protocol::McpCallToolResult;

/// Threshold above which single-call text/JSON outputs are stored in the ephemeral scratchpad.
pub const LARGE_RESULT_THRESHOLD_CHARS: usize = 12_000;
const PREVIEW_CHARS: usize = 1_000;
const MAX_ENTRIES_PER_SESSION: usize = 32;
const MAX_ENTRIES: usize = 128;
const MAX_VARS_PER_SESSION: usize = 32;
const MAX_VARS: usize = 128;
const MAX_VAR_KEY_CHARS: usize = 64;
const MAX_ENTRY_BYTES: usize = 2 * 1024 * 1024;
const MAX_BYTES_PER_SESSION: usize = 8 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const ENTRY_TTL: Duration = Duration::from_secs(1800);

/// Validates a Code Mode session variable key, rejecting empty, oversized, and prototype-polluting keys.
pub fn validate_var_key(key: &str) -> Result<String, String> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_VAR_KEY_CHARS {
        return Err(format!(
            "Variable key must be 1..={MAX_VAR_KEY_CHARS} characters."
        ));
    }
    if matches!(trimmed, "__proto__" | "prototype" | "constructor") {
        return Err(format!("Reserved variable key `{trimmed}` is not allowed."));
    }
    Ok(trimmed.to_string())
}

fn random_result_id() -> String {
    let mut bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(28);
    out.push_str("res_");
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[derive(Debug, Clone)]
struct ScratchpadEntry {
    id: String,
    session_id: String,
    #[allow(dead_code)]
    tool_name: String,
    created_at: Instant,
    raw_text: String,
    parsed_json: Option<Value>,
    byte_len: usize,
}

#[derive(Debug, Clone)]
struct VarEntry {
    value: Value,
    byte_len: usize,
    updated_at: Instant,
}

/// Ephemeral in-memory ring buffer for large tool outputs and cross-turn Code Mode variables.
#[derive(Debug, Default)]
pub struct ResultScratchpad {
    entries: RwLock<VecDeque<ScratchpadEntry>>,
    vars: RwLock<HashMap<(String, String), VarEntry>>,
}

impl ResultScratchpad {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn store(&self, tool_name: &str, raw_text: String, parsed_json: Option<Value>) -> String {
        self.store_for_session("default", tool_name, raw_text, parsed_json)
    }

    pub fn store_for_session(
        &self,
        session_id: &str,
        tool_name: &str,
        mut raw_text: String,
        mut parsed_json: Option<Value>,
    ) -> String {
        if raw_text.len() > MAX_ENTRY_BYTES {
            let cut = floor_char_boundary(&raw_text, MAX_ENTRY_BYTES);
            raw_text.truncate(cut);
            parsed_json = None;
        }
        let id = random_result_id();
        let entry = ScratchpadEntry {
            id: id.clone(),
            session_id: session_id.to_string(),
            tool_name: tool_name.to_string(),
            created_at: Instant::now(),
            byte_len: raw_text.len(),
            raw_text,
            parsed_json,
        };

        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        prune_expired(&mut guard);
        guard.push_back(entry);

        // Enforce per-session quotas first so one session cannot evict another session's results.
        let mut session_count = guard.iter().filter(|e| e.session_id == session_id).count();
        while session_count > MAX_ENTRIES_PER_SESSION {
            if let Some(idx) = guard.iter().position(|e| e.session_id == session_id) {
                guard.remove(idx);
                session_count -= 1;
            } else {
                break;
            }
        }
        let mut session_bytes: usize = guard
            .iter()
            .filter(|e| e.session_id == session_id)
            .map(|e| e.byte_len)
            .sum();
        while session_bytes > MAX_BYTES_PER_SESSION && session_count > 1 {
            if let Some(idx) = guard.iter().position(|e| e.session_id == session_id) {
                if let Some(evicted) = guard.remove(idx) {
                    session_bytes = session_bytes.saturating_sub(evicted.byte_len);
                    session_count -= 1;
                }
            } else {
                break;
            }
        }

        while guard.len() > MAX_ENTRIES {
            guard.pop_front();
        }
        let mut total_bytes: usize = guard.iter().map(|e| e.byte_len).sum();
        while total_bytes > MAX_TOTAL_BYTES && guard.len() > 1 {
            if let Some(evicted) = guard.pop_front() {
                total_bytes = total_bytes.saturating_sub(evicted.byte_len);
            }
        }
        id
    }

    pub fn get(&self, id: &str) -> Option<(String, Option<Value>)> {
        self.get_for_session("default", id)
    }

    pub fn get_for_session(&self, session_id: &str, id: &str) -> Option<(String, Option<Value>)> {
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        prune_expired(&mut guard);
        guard
            .iter()
            .find(|e| e.id == id && e.session_id == session_id)
            .map(|e| (e.raw_text.clone(), e.parsed_json.clone()))
    }

    pub fn clear_session(&self, session_id: &str) {
        if let Ok(mut guard) = self.entries.write() {
            guard.retain(|e| e.session_id != session_id);
        }
        if let Ok(mut guard) = self.vars.write() {
            guard.retain(|(sid, _), _| sid != session_id);
        }
    }

    /// Saves a cross-turn session variable in memory (subject to TTL and byte caps).
    pub fn set_var(&self, key: &str, value: Value) -> Result<(), String> {
        self.set_var_for_session("default", key, value)
    }

    pub fn set_var_for_session(
        &self,
        session_id: &str,
        key: &str,
        value: Value,
    ) -> Result<(), String> {
        let trimmed = validate_var_key(key)?;
        if value.is_null() {
            let mut guard = self.vars.write().unwrap_or_else(|e| e.into_inner());
            prune_expired_vars(&mut guard);
            guard.remove(&(session_id.to_string(), trimmed));
            return Ok(());
        }
        let serialized = serde_json::to_string(&value)
            .map_err(|e| format!("Failed to serialize variable `{trimmed}`: {e}"))?;
        let byte_len = serialized.len();
        if byte_len > MAX_ENTRY_BYTES {
            return Err(format!(
                "Variable `{trimmed}` exceeds max size ({MAX_ENTRY_BYTES} bytes)."
            ));
        }

        let mut guard = self.vars.write().unwrap_or_else(|e| e.into_inner());
        prune_expired_vars(&mut guard);
        guard.insert(
            (session_id.to_string(), trimmed),
            VarEntry {
                value,
                byte_len,
                updated_at: Instant::now(),
            },
        );

        // Enforce per-session quotas first so one session cannot evict another session's variables.
        let mut session_count = guard.keys().filter(|(sid, _)| sid == session_id).count();
        while session_count > MAX_VARS_PER_SESSION {
            if let Some(oldest) = guard
                .iter()
                .filter(|((sid, _), _)| sid == session_id)
                .min_by_key(|(_, v)| v.updated_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
                session_count -= 1;
            } else {
                break;
            }
        }
        let mut session_bytes: usize = guard
            .iter()
            .filter(|((sid, _), _)| sid == session_id)
            .map(|(_, v)| v.byte_len)
            .sum();
        while session_bytes > MAX_BYTES_PER_SESSION && session_count > 1 {
            if let Some(oldest) = guard
                .iter()
                .filter(|((sid, _), _)| sid == session_id)
                .min_by_key(|(_, v)| v.updated_at)
                .map(|(k, _)| k.clone())
            {
                if let Some(removed) = guard.remove(&oldest) {
                    session_bytes = session_bytes.saturating_sub(removed.byte_len);
                    session_count -= 1;
                }
            } else {
                break;
            }
        }

        while guard.len() > MAX_VARS {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, v)| v.updated_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            } else {
                break;
            }
        }
        let mut total_bytes: usize = guard.values().map(|v| v.byte_len).sum();
        while total_bytes > MAX_TOTAL_BYTES && guard.len() > 1 {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, v)| v.updated_at)
                .map(|(k, _)| k.clone())
            {
                if let Some(removed) = guard.remove(&oldest) {
                    total_bytes = total_bytes.saturating_sub(removed.byte_len);
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Retrieves a cross-turn session variable if present and not expired.
    pub fn get_var(&self, key: &str) -> Option<Value> {
        self.get_var_for_session("default", key)
    }

    pub fn get_var_for_session(&self, session_id: &str, key: &str) -> Option<Value> {
        let trimmed = key.trim();
        let mut guard = self.vars.write().unwrap_or_else(|e| e.into_inner());
        prune_expired_vars(&mut guard);
        guard
            .get(&(session_id.to_string(), trimmed.to_string()))
            .map(|v| v.value.clone())
    }

    /// Deletes a cross-turn session variable, returning true if it existed.
    pub fn delete_var(&self, key: &str) -> bool {
        self.delete_var_for_session("default", key)
    }

    pub fn delete_var_for_session(&self, session_id: &str, key: &str) -> bool {
        let trimmed = key.trim();
        let mut guard = self.vars.write().unwrap_or_else(|e| e.into_inner());
        prune_expired_vars(&mut guard);
        guard
            .remove(&(session_id.to_string(), trimmed.to_string()))
            .is_some()
    }

    /// Lists active cross-turn session variable names sorted alphabetically.
    pub fn list_vars(&self) -> Vec<String> {
        self.list_vars_for_session("default")
    }

    pub fn list_vars_for_session(&self, session_id: &str) -> Vec<String> {
        let mut guard = self.vars.write().unwrap_or_else(|e| e.into_inner());
        prune_expired_vars(&mut guard);
        let mut keys: Vec<String> = guard
            .keys()
            .filter(|(sid, _)| sid == session_id)
            .map(|(_, k)| k.clone())
            .collect();
        keys.sort();
        keys
    }

    /// Guards single-call `call_tool` outputs against context bloat while leaving errors and
    /// non-text content (such as Desktop Pilot images) untouched.
    pub fn guard_single_call_result(
        &self,
        tool_name: &str,
        out: McpCallToolResult,
    ) -> McpCallToolResult {
        self.guard_result_for_session("default", tool_name, out, LARGE_RESULT_THRESHOLD_CHARS)
    }

    pub fn guard_single_call_result_for_session(
        &self,
        session_id: &str,
        tool_name: &str,
        out: McpCallToolResult,
    ) -> McpCallToolResult {
        self.guard_result_for_session(session_id, tool_name, out, LARGE_RESULT_THRESHOLD_CHARS)
    }

    /// Guards tool outputs exceeding `threshold_chars` by caching them in the scratchpad
    /// and auto-minifies pretty-printed JSON text blocks.
    pub fn guard_result_with_threshold(
        &self,
        tool_name: &str,
        out: McpCallToolResult,
        threshold_chars: usize,
    ) -> McpCallToolResult {
        self.guard_result_for_session("default", tool_name, out, threshold_chars)
    }

    pub fn guard_result_for_session(
        &self,
        session_id: &str,
        tool_name: &str,
        mut out: McpCallToolResult,
        threshold_chars: usize,
    ) -> McpCallToolResult {
        if out.is_error {
            return out;
        }
        if out.content.iter().any(|c| c.kind != "text") {
            return out;
        }

        compact_json_text_blocks(&mut out);

        let structured = out
            .extra
            .get("structuredContent")
            .filter(|v| !v.is_null())
            .cloned();

        let text_joined: String = out
            .content
            .iter()
            .filter_map(|c| c.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n");

        let (raw_text, parsed_json) = if let Some(sc) = structured {
            let serialized = serde_json::to_string(&sc).unwrap_or_else(|_| text_joined.clone());
            if serialized.chars().count() > threshold_chars {
                (serialized, Some(sc))
            } else if text_joined.chars().count() > threshold_chars {
                let parsed = serde_json::from_str::<Value>(&text_joined).ok();
                (text_joined, parsed)
            } else {
                return out;
            }
        } else {
            if text_joined.chars().count() <= threshold_chars {
                return out;
            }
            let parsed = serde_json::from_str::<Value>(&text_joined).ok();
            (text_joined, parsed)
        };

        let total_chars = raw_text.chars().count();
        let line_count = raw_text.lines().count();
        let shape = parsed_json
            .as_ref()
            .map(|v| summarize_json_shape(v, 0));
        let preview = truncate_chars(&raw_text, PREVIEW_CHARS);
        let result_id = self.store_for_session(session_id, tool_name, raw_text, parsed_json);

        let mut summary = json!({
            "truncated": true,
            "result_id": result_id,
            "tool": tool_name,
            "total_chars": total_chars,
            "line_count": line_count,
            "preview": preview,
            "hint": format!(
                "Full output cached in Waystone scratchpad. Filter/extract it with zero context bloat via call_tool({{ code: \"const data = await readResult('{result_id}'); return /* filtered */;\" }}), or pass raw: true to call_tool."
            )
        });
        if let Some(shape_str) = shape {
            summary["shape"] = json!(shape_str);
        }
        McpCallToolResult::json_text(&summary)
    }
}

/// Minifies any pretty-printed JSON text blocks in-place when doing so reduces length.
pub fn compact_json_text_blocks(out: &mut McpCallToolResult) {
    if out.is_error || out.content.iter().any(|c| c.kind != "text") {
        return;
    }
    for block in &mut out.content {
        let Some(text) = block.text.as_mut() else {
            continue;
        };
        let trimmed = text.trim();
        if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if let Ok(minified) = serde_json::to_string(&val) {
                if minified.len() < text.len() {
                    *text = minified;
                }
            }
        }
    }
}

fn prune_expired_vars(vars: &mut HashMap<(String, String), VarEntry>) {
    let now = Instant::now();
    vars.retain(|_, v| now.duration_since(v.updated_at) < ENTRY_TTL);
}

fn prune_expired(entries: &mut VecDeque<ScratchpadEntry>) {
    let now = Instant::now();
    while let Some(front) = entries.front() {
        if now.duration_since(front.created_at) >= ENTRY_TTL {
            entries.pop_front();
        } else {
            break;
        }
    }
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}...", &s[..idx]),
        None => s.to_string(),
    }
}

/// Summarizes the top-level structure of a JSON value for compact large-result previews.
pub fn summarize_json_shape(val: &Value, depth: usize) -> String {
    match val {
        Value::Null => "null".to_string(),
        Value::Bool(_) => "boolean".to_string(),
        Value::Number(_) => "number".to_string(),
        Value::String(s) => format!("string[{}]", s.chars().count()),
        Value::Array(arr) => {
            if arr.is_empty() {
                "array[0]".to_string()
            } else if depth >= 2 {
                format!("array[{}]", arr.len())
            } else {
                let first_shape = summarize_json_shape(&arr[0], depth + 1);
                format!("array[{}] of {}", arr.len(), first_shape)
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                "object {}".to_string()
            } else if depth >= 2 {
                let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
                keys.sort();
                keys.truncate(8);
                format!("object {{{}}}", keys.join(", "))
            } else {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                let mut parts = Vec::new();
                for k in keys.iter().take(8) {
                    let sub = summarize_json_shape(&map[*k], depth + 1);
                    parts.push(format!("{k}: {sub}"));
                }
                if keys.len() > 8 {
                    parts.push(format!("... +{} more", keys.len() - 8));
                }
                format!("object {{{}}}", parts.join(", "))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::McpContent;

    #[test]
    fn small_and_image_results_pass_through_unchanged() {
        let pad = ResultScratchpad::new();
        let small = McpCallToolResult::text("hello world");
        let out = pad.guard_single_call_result("mock__echo", small);
        assert_eq!(out.content[0].text.as_deref(), Some("hello world"));

        let huge_b64 = "A".repeat(LARGE_RESULT_THRESHOLD_CHARS + 5000);
        let img = McpCallToolResult {
            content: vec![McpContent::image(huge_b64.clone(), "image/png")],
            is_error: false,
            extra: serde_json::Map::new(),
        };
        let img_out = pad.guard_single_call_result("desktop-pilot__capture_screen", img);
        assert_eq!(img_out.content[0].kind, "image");
        assert_eq!(img_out.content[0].extra["data"], huge_b64);
    }

    #[test]
    fn large_json_is_cached_with_shape_summary_and_retrievable() {
        let pad = ResultScratchpad::new();
        let rows: Vec<Value> = (0..600)
            .map(|i| json!({ "id": i, "subject": format!("Message {i} with extra padding text") }))
            .collect();
        let raw = serde_json::to_string(&json!({ "items": rows, "nextPageToken": "abc" })).unwrap();
        assert!(raw.chars().count() > LARGE_RESULT_THRESHOLD_CHARS);

        let guarded = pad.guard_single_call_result("gmail__list", McpCallToolResult::text(raw));
        let summary: Value = serde_json::from_str(guarded.content[0].text.as_deref().unwrap()).unwrap();
        assert_eq!(summary["truncated"], true);
        let rid = summary["result_id"].as_str().unwrap();
        assert!(summary["shape"].as_str().unwrap().contains("items: array[600]"));

        let (cached_raw, cached_json) = pad.get(rid).unwrap();
        assert!(cached_raw.len() > LARGE_RESULT_THRESHOLD_CHARS);
        assert_eq!(cached_json.unwrap()["nextPageToken"], "abc");
    }

    #[test]
    fn evicts_oldest_when_max_entries_exceeded() {
        let pad = ResultScratchpad::new();
        let mut ids = Vec::new();
        for i in 0..(MAX_ENTRIES + 4) {
            ids.push(pad.store("t", format!("payload-{i}"), None));
        }
        assert!(pad.get(&ids[0]).is_none());
        assert!(pad.get(ids.last().unwrap()).is_some());
    }

    #[test]
    fn minifies_pretty_json_and_manages_session_vars() {
        let pad = ResultScratchpad::new();
        let pretty = "{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ]\n}";
        let out = pad.guard_single_call_result("mock__pretty", McpCallToolResult::text(pretty));
        assert_eq!(out.content[0].text.as_deref(), Some("{\"a\":1,\"b\":[2,3]}"));

        pad.set_var("items", json!([1, 2, 3])).unwrap();
        assert_eq!(pad.get_var("items"), Some(json!([1, 2, 3])));
        assert_eq!(pad.list_vars(), vec!["items".to_string()]);
        assert!(pad.delete_var("items"));
        assert_eq!(pad.get_var("items"), None);

        // M3: null clears var; missing returns None; reserved keys rejected (L6)
        pad.set_var("clearme", json!("value")).unwrap();
        pad.set_var("clearme", Value::Null).unwrap();
        assert_eq!(pad.get_var("clearme"), None);
        assert!(validate_var_key("__proto__").is_err());
        assert!(validate_var_key("constructor").is_err());
        assert!(validate_var_key("prototype").is_err());
        assert!(pad.set_var("__proto__", json!({"polluted": true})).is_err());

        // M1: unguessable non-sequential IDs and session isolation
        let id_a = pad.store_for_session("sess-a", "t", "secret-a".into(), None);
        let id_b = pad.store_for_session("sess-b", "t", "secret-b".into(), None);
        assert!(id_a.starts_with("res_") && id_a.len() == 28);
        assert_ne!(id_a, id_b);
        assert!(pad.get_for_session("sess-b", &id_a).is_none());
        assert!(pad.get_for_session("sess-a", &id_a).is_some());
    }

    #[test]
    fn per_session_quota_prevents_cross_session_eviction() {
        let pad = ResultScratchpad::new();
        let victim_res = pad.store_for_session("victim", "t", "important".into(), None);
        pad.set_var_for_session("victim", "k", json!("keep")).unwrap();

        for i in 0..(MAX_ENTRIES_PER_SESSION + 20) {
            pad.store_for_session("spammer", "t", format!("spam-{i}"), None);
        }
        for i in 0..(MAX_VARS_PER_SESSION + 20) {
            pad.set_var_for_session("spammer", &format!("v{i}"), json!(i))
                .unwrap();
        }

        assert!(pad.get_for_session("victim", &victim_res).is_some());
        assert_eq!(
            pad.get_var_for_session("victim", "k"),
            Some(json!("keep"))
        );
        assert!(pad.list_vars_for_session("spammer").len() <= MAX_VARS_PER_SESSION);
    }
}
