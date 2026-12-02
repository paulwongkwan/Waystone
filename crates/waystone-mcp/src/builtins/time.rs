use anyhow::{Context, Result};
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};

use crate::protocol::{McpCallToolResult, McpToolDef};

pub fn tools() -> Vec<McpToolDef> {
    vec![
        McpToolDef {
            name: "get_current_time".into(),
            description: Some(
                "Get the current date and time in UTC, local Windows time, or a specific IANA timezone."
                    .into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "timezone": { "type": "string", "description": "Optional IANA timezone, e.g. America/New_York, Asia/Taipei, UTC" }
                }
            }),
        },
        McpToolDef {
            name: "convert_timezone".into(),
            description: Some(
                "Convert a timestamp between two IANA timezones.".into(),
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "time": { "type": "string", "description": "RFC3339 timestamp or `YYYY-MM-DD HH:MM`" },
                    "from_tz": { "type": "string", "description": "Source IANA timezone (default UTC)" },
                    "to_tz": { "type": "string", "description": "Target IANA timezone" }
                },
                "required": ["time", "to_tz"]
            }),
        },
    ]
}

pub fn call(tool_name: &str, args: Value) -> Result<McpCallToolResult> {
    match tool_name {
        "get_current_time" => {
            let now_utc = Utc::now();
            if let Some(tz_str) = args
                .get("timezone")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let tz: Tz = match tz_str.parse() {
                    Ok(t) => t,
                    Err(_) => {
                        return Ok(McpCallToolResult::error(format!(
                            "Invalid IANA timezone: {tz_str}"
                        )))
                    }
                };
                let zoned = now_utc.with_timezone(&tz);
                Ok(McpCallToolResult::json_text(&json!({
                    "timezone": tz.name(),
                    "iso8601": zoned.to_rfc3339(),
                    "unix_timestamp": now_utc.timestamp()
                })))
            } else {
                let local = Local::now();
                Ok(McpCallToolResult::json_text(&json!({
                    "utc": now_utc.to_rfc3339(),
                    "local": local.to_rfc3339(),
                    "unix_timestamp": now_utc.timestamp()
                })))
            }
        }
        "convert_timezone" => {
            let raw_time = args
                .get("time")
                .and_then(|v| v.as_str())
                .context("Missing `time`")?;
            let from_tz_str = args
                .get("from_tz")
                .and_then(|v| v.as_str())
                .unwrap_or("UTC");
            let to_tz_str = args
                .get("to_tz")
                .and_then(|v| v.as_str())
                .context("Missing `to_tz`")?;

            let from_tz: Tz = match from_tz_str.parse() {
                Ok(t) => t,
                Err(_) => {
                    return Ok(McpCallToolResult::error(format!(
                        "Invalid from_tz: {from_tz_str}"
                    )))
                }
            };
            let to_tz: Tz = match to_tz_str.parse() {
                Ok(t) => t,
                Err(_) => {
                    return Ok(McpCallToolResult::error(format!(
                        "Invalid to_tz: {to_tz_str}"
                    )))
                }
            };

            let utc_dt: DateTime<Utc> = if let Ok(dt) = DateTime::parse_from_rfc3339(raw_time) {
                dt.with_timezone(&Utc)
            } else if let Ok(naive) = NaiveDateTime::parse_from_str(raw_time, "%Y-%m-%d %H:%M") {
                match from_tz.from_local_datetime(&naive).single() {
                    Some(dt) => dt.with_timezone(&Utc),
                    None => {
                        return Ok(McpCallToolResult::error(
                            "Ambiguous or invalid local datetime",
                        ))
                    }
                }
            } else if let Ok(naive) = NaiveDateTime::parse_from_str(raw_time, "%Y-%m-%d %H:%M:%S")
            {
                match from_tz.from_local_datetime(&naive).single() {
                    Some(dt) => dt.with_timezone(&Utc),
                    None => {
                        return Ok(McpCallToolResult::error(
                            "Ambiguous or invalid local datetime",
                        ))
                    }
                }
            } else {
                return Ok(McpCallToolResult::error(
                    "Unrecognized time format; use RFC3339 or `YYYY-MM-DD HH:MM`",
                ));
            };

            let converted = utc_dt.with_timezone(&to_tz);
            Ok(McpCallToolResult::json_text(&json!({
                "source": raw_time,
                "from_tz": from_tz.name(),
                "to_tz": to_tz.name(),
                "converted": converted.to_rfc3339()
            })))
        }
        _ => Ok(McpCallToolResult::error(format!(
            "Unknown time tool: {tool_name}"
        ))),
    }
}
