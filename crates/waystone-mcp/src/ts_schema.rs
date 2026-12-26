use serde_json::Value;
use std::collections::HashSet;

/// Controls how `search_tools` formats parameter schemas in its response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaFormat {
    /// Compact single-line TypeScript call signature (`plugin__tool(args: { ... })`).
    Ts,
    /// Full raw JSON Schema (`input_schema` object).
    Json,
    /// Omit schema/signature completely.
    None,
}

const MAX_SIGNATURE_CHARS: usize = 1_200;
const MAX_ENUM_VARIANTS: usize = 8;
const MAX_OBJECT_DEPTH: usize = 3;
const MAX_SCHEMA_DEPTH: usize = 16;

/// Resolves a local JSON Pointer `$ref` (`#/$defs/...` or `#/definitions/...`) against `root`.
pub fn resolve_local_ref<'a>(root: &'a Value, schema: &'a Value) -> Option<&'a Value> {
    let ref_str = schema.get("$ref").and_then(|v| v.as_str())?;
    let pointer = ref_str.strip_prefix('#')?;
    if pointer.is_empty() {
        return Some(root);
    }
    root.pointer(pointer)
}

/// Renders a JSON Schema `input_schema` as a compact single-line TypeScript call signature.
pub fn render_tool_ts_signature(qualified_name: &str, schema: &Value) -> String {
    let mut visited = HashSet::new();
    let (resolved, entered_refs) = deref_schema(schema, schema, &mut visited);
    let props = resolved.get("properties").and_then(|v| v.as_object());
    let Some(props) = props else {
        for r in entered_refs {
            visited.remove(&r);
        }
        return format!("{qualified_name}(args?: {{}})");
    };
    if props.is_empty() {
        for r in entered_refs {
            visited.remove(&r);
        }
        return format!("{qualified_name}(args?: {{}})");
    }

    let required: HashSet<&str> = resolved
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    let args_optional = required.is_empty();
    let body = render_object_body(schema, props, &required, 0, 0, &mut visited);
    for r in entered_refs {
        visited.remove(&r);
    }
    let sig = if args_optional {
        format!("{qualified_name}(args?: {body})")
    } else {
        format!("{qualified_name}(args: {body})")
    };

    truncate_signature(sig, MAX_SIGNATURE_CHARS)
}

fn deref_schema<'a>(
    root: &'a Value,
    schema: &'a Value,
    visited: &mut HashSet<String>,
) -> (&'a Value, Vec<String>) {
    let mut cur = schema;
    let mut entered = Vec::new();
    while let Some(ref_str) = cur.get("$ref").and_then(|v| v.as_str()) {
        if !visited.insert(ref_str.to_string()) {
            break;
        }
        entered.push(ref_str.to_string());
        if let Some(target) = resolve_local_ref(root, cur) {
            cur = target;
        } else {
            break;
        }
    }
    (cur, entered)
}

fn is_valid_js_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn format_prop_key(key: &str) -> String {
    if is_valid_js_ident(key) {
        key.to_string()
    } else {
        serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""))
    }
}

fn render_object_body(
    root: &Value,
    props: &serde_json::Map<String, Value>,
    required: &HashSet<&str>,
    obj_depth: usize,
    depth: usize,
    visited: &mut HashSet<String>,
) -> String {
    if obj_depth >= MAX_OBJECT_DEPTH || depth >= MAX_SCHEMA_DEPTH {
        return "Record<string, any>".to_string();
    }
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort();

    let mut parts = Vec::with_capacity(keys.len());
    for key in keys {
        let val = &props[key];
        let opt = if required.contains(key.as_str()) {
            ""
        } else {
            "?"
        };
        let ty = render_type(root, val, obj_depth + 1, depth + 1, visited);
        parts.push(format!("{}{opt}: {ty}", format_prop_key(key)));
    }
    format!("{{ {} }}", parts.join("; "))
}

fn render_literal(v: &Value) -> String {
    match v {
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\"")),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        _ => "any".to_string(),
    }
}

fn render_type(
    root: &Value,
    schema: &Value,
    obj_depth: usize,
    depth: usize,
    visited: &mut HashSet<String>,
) -> String {
    if depth >= MAX_SCHEMA_DEPTH {
        return "any".to_string();
    }
    if let Some(ref_str) = schema.get("$ref").and_then(|v| v.as_str()) {
        if !visited.insert(ref_str.to_string()) {
            return "any".to_string();
        }
        let out = if let Some(target) = resolve_local_ref(root, schema) {
            render_type(root, target, obj_depth, depth + 1, visited)
        } else {
            "any".to_string()
        };
        visited.remove(ref_str);
        return out;
    }

    if let Some(cval) = schema.get("const") {
        return render_literal(cval);
    }

    if let Some(enum_vals) = schema.get("enum").and_then(|v| v.as_array()) {
        if !enum_vals.is_empty() {
            let mut items: Vec<String> = enum_vals
                .iter()
                .take(MAX_ENUM_VARIANTS)
                .map(render_literal)
                .collect();
            if enum_vals.len() > MAX_ENUM_VARIANTS {
                items.push("...".to_string());
            }
            return items.join(" | ");
        }
    }

    if let Some(all_of) = schema.get("allOf").and_then(|v| v.as_array()) {
        if !all_of.is_empty() {
            let parts: Vec<String> = all_of
                .iter()
                .map(|v| render_type(root, v, obj_depth, depth + 1, visited))
                .collect();
            return parts.join(" & ");
        }
    }

    if let Some(variants) = schema
        .get("anyOf")
        .or_else(|| schema.get("oneOf"))
        .and_then(|v| v.as_array())
    {
        if !variants.is_empty() {
            let parts: Vec<String> = variants
                .iter()
                .map(|v| render_type(root, v, obj_depth, depth + 1, visited))
                .collect();
            return parts.join(" | ");
        }
    }

    if let Some(ty_arr) = schema.get("type").and_then(|v| v.as_array()) {
        let parts: Vec<String> = ty_arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(|t| render_primitive_or_compound(root, t, schema, obj_depth, depth + 1, visited))
            .collect();
        if !parts.is_empty() {
            return parts.join(" | ");
        }
    }

    if let Some(ty) = schema.get("type").and_then(|v| v.as_str()) {
        return render_primitive_or_compound(root, ty, schema, obj_depth, depth + 1, visited);
    }

    if schema.get("properties").and_then(|v| v.as_object()).is_some() {
        return render_primitive_or_compound(root, "object", schema, obj_depth, depth + 1, visited);
    }

    "any".to_string()
}

fn render_primitive_or_compound(
    root: &Value,
    ty: &str,
    schema: &Value,
    obj_depth: usize,
    depth: usize,
    visited: &mut HashSet<String>,
) -> String {
    if depth >= MAX_SCHEMA_DEPTH {
        return "any".to_string();
    }
    match ty {
        "string" => "string".to_string(),
        "number" | "integer" => "number".to_string(),
        "boolean" => "boolean".to_string(),
        "null" => "null".to_string(),
        "array" => {
            let item_ty = schema
                .get("items")
                .map(|items| render_type(root, items, obj_depth, depth + 1, visited))
                .unwrap_or_else(|| "any".to_string());
            if item_ty.contains(" | ") || item_ty.contains(" & ") {
                format!("({item_ty})[]")
            } else {
                format!("{item_ty}[]")
            }
        }
        "object" => {
            let Some(props) = schema.get("properties").and_then(|v| v.as_object()) else {
                return "Record<string, any>".to_string();
            };
            if props.is_empty() {
                return "Record<string, any>".to_string();
            }
            let required: HashSet<&str> = schema
                .get("required")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            render_object_body(root, props, &required, obj_depth, depth, visited)
        }
        _ => "any".to_string(),
    }
}

fn truncate_signature(sig: String, max_chars: usize) -> String {
    if sig.chars().count() <= max_chars {
        return sig;
    }
    let keep = max_chars.saturating_sub(6);
    let end = sig
        .char_indices()
        .nth(keep)
        .map(|(idx, _)| idx)
        .unwrap_or(sig.len());
    format!("{} ...}})", &sig[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_empty_and_simple_schemas() {
        assert_eq!(
            render_tool_ts_signature("ping", &json!({"type": "object"})),
            "ping(args?: {})"
        );
        assert_eq!(
            render_tool_ts_signature(
                "mock-time__get_current_time",
                &json!({
                    "type": "object",
                    "properties": {
                        "timezone": { "type": "string" }
                    },
                    "required": ["timezone"]
                })
            ),
            "mock-time__get_current_time(args: { timezone: string })"
        );
    }

    #[test]
    fn renders_optional_enums_arrays_unions_and_quoted_keys() {
        let sig = render_tool_ts_signature(
            "demo__query",
            &json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer" },
                    "mode": { "type": "string", "enum": ["fast", "full"] },
                    "tags": { "type": "array", "items": { "type": ["string", "number"] } },
                    "x-trace": { "type": "boolean" },
                    "filter": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" }
                        },
                        "required": ["id"]
                    }
                },
                "required": ["mode"]
            }),
        );
        assert_eq!(
            sig,
            "demo__query(args: { filter?: { id: string }; limit?: number; mode: \"fast\" | \"full\"; tags?: (string | number)[]; \"x-trace\"?: boolean })"
        );
    }

    #[test]
    fn caps_long_enums_depth_and_total_length() {
        let many_enums: Vec<Value> = (0..15).map(|i| json!(format!("v{i}"))).collect();
        let sig = render_tool_ts_signature(
            "demo__enum",
            &json!({
                "type": "object",
                "properties": {
                    "kind": { "enum": many_enums }
                }
            }),
        );
        assert!(sig.contains("| ..."));

        let mut props = serde_json::Map::new();
        for i in 0..80 {
            props.insert(
                format!("very_long_property_name_{i:02}"),
                json!({ "type": "string" }),
            );
        }
        let big = render_tool_ts_signature("demo__huge", &json!({ "type": "object", "properties": props }));
        assert!(big.chars().count() <= MAX_SIGNATURE_CHARS);
        assert!(big.ends_with(" ...})"));
    }

    #[test]
    fn handles_cyclic_refs_and_deeply_nested_schemas_without_stack_overflow() {
        let cyclic = json!({
            "$defs": {
                "Node": {
                    "anyOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "$ref": "#/$defs/Node" } }
                    ]
                }
            },
            "type": "object",
            "properties": {
                "a": { "$ref": "#/$defs/Node" },
                "b": { "$ref": "#/$defs/Node" }
            }
        });
        let sig = render_tool_ts_signature("demo__tree", &cyclic);
        assert!(sig.contains("a?: string | any[]"));
        assert!(sig.contains("b?: string | any[]"));

        // Deeply nested arrays (beyond MAX_SCHEMA_DEPTH)
        let mut deep = json!({ "type": "string" });
        for _ in 0..40 {
            deep = json!({ "type": "array", "items": deep });
        }
        let deep_sig = render_tool_ts_signature(
            "demo__deep",
            &json!({ "type": "object", "properties": { "nested": deep } }),
        );
        assert!(deep_sig.starts_with("demo__deep(args?: { nested?: "));
    }
}
