use serde_json::Value;
use std::collections::HashSet;

use crate::ts_schema::resolve_local_ref;

const MAX_SCHEMA_DEPTH: usize = 16;

pub(crate) fn validate_arguments_against_schema(
    schema: &Value,
    args: &Value,
) -> Result<(), String> {
    if !schema.is_object() {
        return Ok(());
    }
    let mut visited = HashSet::new();
    validate_json_value_inner(schema, schema, args, "arguments", &mut visited, 0)
}

fn schema_allows_null(
    root: &Value,
    schema: &Value,
    visited_refs: &mut HashSet<String>,
    depth: usize,
) -> bool {
    if depth >= MAX_SCHEMA_DEPTH {
        return false;
    }
    if let Some(ref_str) = schema.get("$ref").and_then(|v| v.as_str()) {
        if !visited_refs.insert(ref_str.to_string()) {
            return false;
        }
        let res = resolve_local_ref(root, schema)
            .is_some_and(|target| schema_allows_null(root, target, visited_refs, depth + 1));
        visited_refs.remove(ref_str);
        return res;
    }
    if let Some(ty) = schema.get("type") {
        if ty.as_str() == Some("null") {
            return true;
        }
        if let Some(arr) = ty.as_array() {
            if arr.iter().any(|v| v.as_str() == Some("null")) {
                return true;
            }
        }
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(arr) = schema.get(key).and_then(|v| v.as_array()) {
            if arr
                .iter()
                .any(|sub| schema_allows_null(root, sub, visited_refs, depth + 1))
            {
                return true;
            }
        }
    }
    false
}

fn validate_json_value_inner(
    root: &Value,
    schema: &Value,
    val: &Value,
    path: &str,
    visited_refs: &mut HashSet<String>,
    depth: usize,
) -> Result<(), String> {
    if depth >= MAX_SCHEMA_DEPTH {
        return Ok(());
    }
    if let Some(ref_str) = schema.get("$ref").and_then(|v| v.as_str()) {
        if visited_refs.contains(ref_str) {
            return Ok(());
        }
        if let Some(target) = resolve_local_ref(root, schema) {
            visited_refs.insert(ref_str.to_string());
            let res = validate_json_value_inner(root, target, val, path, visited_refs, depth + 1);
            visited_refs.remove(ref_str);
            return res;
        }
    }

    let Some(s_obj) = schema.as_object() else {
        return Ok(());
    };

    if let Some(all_of) = s_obj.get("allOf").and_then(|v| v.as_array()) {
        for sub in all_of {
            validate_json_value_inner(root, sub, val, path, visited_refs, depth + 1)?;
        }
    }

    if let Some(any_of) = s_obj.get("anyOf").and_then(|v| v.as_array()) {
        if !any_of.is_empty()
            && !any_of.iter().any(|sub| {
                validate_json_value_inner(root, sub, val, path, visited_refs, depth + 1).is_ok()
            })
        {
            return Err(format!("`{path}` does not match any allowed schema variant"));
        }
    }

    if let Some(one_of) = s_obj.get("oneOf").and_then(|v| v.as_array()) {
        if !one_of.is_empty() {
            let matches = one_of
                .iter()
                .filter(|sub| {
                    validate_json_value_inner(root, sub, val, path, visited_refs, depth + 1).is_ok()
                })
                .count();
            if matches != 1 {
                return Err(format!(
                    "`{path}` must match exactly one schema variant in oneOf"
                ));
            }
        }
    }

    if let Some(cval) = s_obj.get("const") {
        if val != cval {
            return Err(format!("`{path}` must equal constant `{cval}`"));
        }
    }

    if let Some(enum_vals) = s_obj.get("enum").and_then(|v| v.as_array()) {
        if !enum_vals.iter().any(|e| e == val) {
            let allowed: Vec<String> = enum_vals.iter().take(20).map(|e| e.to_string()).collect();
            let suffix = if enum_vals.len() > 20 { ", ..." } else { "" };
            return Err(format!(
                "`{path}` must be one of: {}{suffix}",
                allowed.join(", ")
            ));
        }
    }

    if let Some(ty_arr) = s_obj.get("type").and_then(|v| v.as_array()) {
        let allowed: Vec<&str> = ty_arr.iter().filter_map(|v| v.as_str()).collect();
        if !allowed.is_empty() {
            let mut matched = false;
            for ty in &allowed {
                if validate_single_type(root, s_obj, ty, val, path, visited_refs, depth).is_ok() {
                    matched = true;
                    break;
                }
            }
            if !matched {
                return Err(format!(
                    "`{path}` must match one of types [{}]",
                    allowed.join(", ")
                ));
            }
        }
        return Ok(());
    }

    if let Some(ty) = s_obj.get("type").and_then(|v| v.as_str()) {
        validate_single_type(root, s_obj, ty, val, path, visited_refs, depth)?;
    } else if let Some(obj) = val.as_object() {
        validate_object_keywords(root, s_obj, obj, path, visited_refs, depth)?;
    }

    Ok(())
}

fn validate_object_keywords(
    root: &Value,
    s_obj: &serde_json::Map<String, Value>,
    obj: &serde_json::Map<String, Value>,
    path: &str,
    visited_refs: &mut HashSet<String>,
    depth: usize,
) -> Result<(), String> {
    let required: HashSet<&str> = s_obj
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    for r in &required {
        if !obj.contains_key(*r) {
            return Err(format!("Missing required property `{r}`"));
        }
    }
    let props = s_obj.get("properties").and_then(|v| v.as_object());
    let forbid_extra = s_obj
        .get("additionalProperties")
        .and_then(|v| v.as_bool())
        == Some(false);
    if forbid_extra {
        for k in obj.keys() {
            if !props.is_some_and(|m| m.contains_key(k)) {
                return Err(format!("Unknown property `{k}` in `{path}`"));
            }
        }
    }
    if let Some(props_map) = props {
        for (k, v) in obj {
            if let Some(prop_schema) = props_map.get(k) {
                if v.is_null() {
                    if required.contains(k.as_str())
                        && !schema_allows_null(root, prop_schema, visited_refs, depth + 1)
                    {
                        return Err(format!("Required property `{k}` cannot be null"));
                    }
                    continue;
                }
                validate_json_value_inner(root, prop_schema, v, k, visited_refs, depth + 1)?;
            }
        }
    }
    if let Some(ap_schema) = s_obj.get("additionalProperties").filter(|v| v.is_object()) {
        for (k, v) in obj {
            if !props.is_some_and(|m| m.contains_key(k)) {
                let child_path = format!("{path}.{k}");
                validate_json_value_inner(
                    root,
                    ap_schema,
                    v,
                    &child_path,
                    visited_refs,
                    depth + 1,
                )?;
            }
        }
    }
    Ok(())
}

fn validate_single_type(
    root: &Value,
    s_obj: &serde_json::Map<String, Value>,
    ty: &str,
    val: &Value,
    path: &str,
    visited_refs: &mut HashSet<String>,
    depth: usize,
) -> Result<(), String> {
    match ty {
        "null" => {
            if !val.is_null() {
                return Err(format!("`{path}` must be null"));
            }
        }
        "object" => {
            let Some(obj) = val.as_object() else {
                return Err(format!("`{path}` must be an object"));
            };
            validate_object_keywords(root, s_obj, obj, path, visited_refs, depth)?;
        }
        "string" => {
            let Some(s) = val.as_str() else {
                return Err(format!("`{path}` must be a string"));
            };
            if let Some(min_len) = s_obj.get("minLength").and_then(|v| v.as_u64()) {
                if (s.chars().count() as u64) < min_len {
                    return Err(format!("`{path}` length must be >= {min_len}"));
                }
            }
            if let Some(max_len) = s_obj.get("maxLength").and_then(|v| v.as_u64()) {
                if (s.chars().count() as u64) > max_len {
                    return Err(format!("`{path}` length must be <= {max_len}"));
                }
            }
        }
        "integer" => {
            let Some(num) = val.as_i64().map(|n| n as f64).or_else(|| {
                val.as_u64().map(|n| n as f64).or_else(|| {
                    val.as_f64()
                        .filter(|f| f.is_finite() && f.fract() == 0.0)
                })
            }) else {
                return Err(format!("`{path}` must be an integer"));
            };
            if let Some(min) = s_obj.get("minimum").and_then(|v| v.as_f64()) {
                if num < min {
                    return Err(format!("`{path}` must be >= {min}"));
                }
            }
            if let Some(max) = s_obj.get("maximum").and_then(|v| v.as_f64()) {
                if num > max {
                    return Err(format!("`{path}` must be <= {max}"));
                }
            }
        }
        "number" => {
            let Some(num) = val.as_f64().filter(|f| f.is_finite()) else {
                return Err(format!("`{path}` must be a number"));
            };
            if let Some(min) = s_obj.get("minimum").and_then(|v| v.as_f64()) {
                if num < min {
                    return Err(format!("`{path}` must be >= {min}"));
                }
            }
            if let Some(max) = s_obj.get("maximum").and_then(|v| v.as_f64()) {
                if num > max {
                    return Err(format!("`{path}` must be <= {max}"));
                }
            }
        }
        "boolean" if !val.is_boolean() => {
            return Err(format!("`{path}` must be a boolean"));
        }
        "array" => {
            let Some(arr) = val.as_array() else {
                return Err(format!("`{path}` must be an array"));
            };
            if let Some(items_schema) = s_obj.get("items") {
                for (idx, item) in arr.iter().enumerate() {
                    let item_path = format!("{path}[{idx}]");
                    validate_json_value_inner(
                        root,
                        items_schema,
                        item,
                        &item_path,
                        visited_refs,
                        depth + 1,
                    )?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_object_keywords_when_type_is_omitted_and_additional_properties_without_properties() {
        let schema_no_type = json!({
            "properties": { "name": { "type": "string" } },
            "required": ["name"],
            "additionalProperties": false
        });
        assert!(validate_arguments_against_schema(&schema_no_type, &json!({})).is_err());
        assert!(
            validate_arguments_against_schema(&schema_no_type, &json!({ "name": 123 })).is_err()
        );
        assert!(validate_arguments_against_schema(
            &schema_no_type,
            &json!({ "name": "ok", "extra": true })
        )
        .is_err());
        assert!(
            validate_arguments_against_schema(&schema_no_type, &json!({ "name": "ok" })).is_ok()
        );

        let schema_no_props = json!({
            "type": "object",
            "additionalProperties": false
        });
        assert!(validate_arguments_against_schema(&schema_no_props, &json!({})).is_ok());
        assert!(
            validate_arguments_against_schema(&schema_no_props, &json!({ "any": 1 })).is_err()
        );
    }

    #[test]
    fn cyclic_refs_in_schema_allows_null_and_validation_do_not_overflow() {
        let cyclic = json!({
            "$defs": {
                "Loop": {
                    "anyOf": [{ "$ref": "#/$defs/Loop" }]
                }
            },
            "type": "object",
            "properties": {
                "x": { "$ref": "#/$defs/Loop" }
            },
            "required": ["x"]
        });
        let err = validate_arguments_against_schema(&cyclic, &json!({ "x": null })).unwrap_err();
        assert!(err.contains("cannot be null"));

        let mut deep = json!({ "type": "string" });
        for _ in 0..40 {
            deep = json!({ "anyOf": [deep] });
        }
        let deep_obj = json!({
            "type": "object",
            "properties": { "a": deep },
            "required": ["a"]
        });
        assert!(validate_arguments_against_schema(&deep_obj, &json!({ "a": "ok" })).is_ok());
    }
}
