use serde_json::Value;
use crate::keys::Modifier;
use crate::model::{DesktopError, TextLimit};
#[allow(unused_imports)] use super::*;

pub(super) fn req_str(args: &Value, key: &str) -> Result<String, DesktopError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| DesktopError::invalid_args(format!("Missing required argument `{key}`")))
}

pub(super) fn req_app_or_window(args: &Value) -> Result<(String, Option<i64>), DesktopError> {
    let app = opt_str(args, "app").unwrap_or_default();
    let window_id = opt_i64(args, "window_id")?;
    if app == "*" {
        return Err(DesktopError::invalid_args(
            "Wildcard `*` is not valid in `app`; call `list_apps` to discover running applications.",
        ));
    }
    if (app.starts_with("0x") || app.starts_with("0X"))
        && app.len() > 2
        && app[2..].chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err(DesktopError::invalid_args(format!(
            "Hex window ID `{}` cannot be passed in `app`; pass a numeric `window_id` from `list_windows` instead.",
            crate::model::sanitize_error_token(&app)
        )));
    }
    if app.is_empty() && window_id.is_none() {
        return Err(DesktopError::invalid_args(
            "Provide `app` or `window_id`",
        ));
    }
    Ok((app, window_id))
}

pub(super) fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(super) fn opt_usize(args: &Value, key: &str) -> Result<Option<usize>, DesktopError> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_u64() {
        return Ok(Some(n as usize));
    }
    if let Some(s) = v.as_str() {
        if let Ok(n) = s.trim().parse::<usize>() {
            return Ok(Some(n));
        }
    }
    Err(DesktopError::invalid_args(format!(
        "`{key}` must be a positive integer"
    )))
}

pub(super) fn opt_i64(args: &Value, key: &str) -> Result<Option<i64>, DesktopError> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    v.as_i64()
        .filter(|&n| n > 0)
        .map(Some)
        .ok_or_else(|| DesktopError::invalid_args(format!("`{key}` must be a positive integer")))
}

pub(super) fn opt_signed_i64(args: &Value, key: &str) -> Result<Option<i64>, DesktopError> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    v.as_i64()
        .map(Some)
        .ok_or_else(|| DesktopError::invalid_args(format!("`{key}` must be an integer")))
}

pub(super) fn opt_i32(args: &Value, key: &str) -> Result<Option<i32>, DesktopError> {
    let Some(n) = opt_signed_i64(args, key)? else {
        return Ok(None);
    };
    i32::try_from(n).map(Some).map_err(|_| {
        DesktopError::invalid_args(format!(
            "`{key}` ({n}) is out of 32-bit signed integer range"
        ))
    })
}

pub(super) fn opt_u64_clamped(
    args: &Value,
    key: &str,
    min: u64,
    max: u64,
) -> Result<Option<u64>, DesktopError> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(n) = v.as_u64() else {
        return Err(DesktopError::invalid_args(format!(
            "`{key}` must be a non-negative integer"
        )));
    };
    Ok(Some(n.clamp(min, max)))
}

pub(super) fn opt_f64(args: &Value, key: &str) -> Result<Option<f64>, DesktopError> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    v.as_f64()
        .filter(|n| n.is_finite())
        .map(Some)
        .ok_or_else(|| DesktopError::invalid_args(format!("`{key}` must be a finite number")))
}

pub(super) fn parse_text_limit(args: &Value) -> Result<TextLimit, DesktopError> {
    let Some(v) = args.get("text_limit") else {
        return Ok(TextLimit::Default500);
    };
    if v.is_null() {
        return Ok(TextLimit::Default500);
    }
    if let Some(s) = v.as_str() {
        if s.trim().eq_ignore_ascii_case("max") {
            return Ok(TextLimit::Max);
        }
    }
    if let Some(n) = v.as_u64() {
        if n >= 1 {
            return Ok(TextLimit::Chars(n as usize));
        }
    }
    Err(DesktopError::invalid_args(
        "`text_limit` must be a positive integer or \"max\"",
    ))
}

pub(super) fn parse_modifiers(args: &Value) -> Result<Vec<Modifier>, DesktopError> {
    let Some(val) = args.get("modifiers") else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let arr = val.as_array().ok_or_else(|| {
        DesktopError::invalid_args("`modifiers` must be an array of strings")
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            DesktopError::invalid_args("Each entry in `modifiers` must be a string")
        })?;
        let m = match s.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Modifier::Ctrl,
            "alt" | "option" => Modifier::Alt,
            "shift" => Modifier::Shift,
            "super" | "win" | "cmd" | "command" | "meta" => Modifier::Super,
            other => {
                return Err(DesktopError::invalid_args(format!(
                    "Unsupported modifier `{other}`"
                )));
            }
        };
        if !out.contains(&m) {
            out.push(m);
        }
    }
    Ok(out)
}

pub(super) fn parse_u64_hash(args: &Value, key: &str) -> Result<Option<u64>, DesktopError> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(n) = v.as_u64() {
        return Ok(Some(n));
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            if let Ok(n) = u64::from_str_radix(hex, 16) {
                return Ok(Some(n));
            }
        } else if trimmed.len() == 16 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            if let Ok(n) = u64::from_str_radix(trimmed, 16) {
                return Ok(Some(n));
            }
        } else if let Ok(n) = trimmed.parse::<u64>() {
            return Ok(Some(n));
        } else if let Ok(n) = u64::from_str_radix(trimmed, 16) {
            return Ok(Some(n));
        }
    }
    Err(DesktopError::invalid_args(format!(
        "`{key}` must be an integer or hex hash string"
    )))
}

