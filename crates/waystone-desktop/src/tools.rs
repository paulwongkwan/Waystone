use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::backend::{
    self, CaptureScreenParams, ClickParams, DesktopConfig, DragParams, FocusWindowParams,
    GetStateParams, MoveWindowParams, PressKeyParams, QueryParams, ScrollParams,
    SecondaryActionParams, SetValueParams, TypeTextParams,
};
use crate::image_enc::{ImageFormat, DEFAULT_MAX_IMAGE_BYTES};
use crate::model::{
    format_snapshot_header, ActionReceipt, CoordSpace, DeliveryStatus, DesktopContent,
    DesktopError, DesktopToolDef, DesktopToolResult, Rect, ReturnStateMode, TextLimit,
};
use crate::session::SessionStore;

pub fn is_tool_supported_on_current_os(name: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        let _ = name;
        true
    }
    #[cfg(target_os = "linux")]
    {
        !matches!(
            name,
            "query_elements" | "perform_secondary_action" | "set_value"
        )
    }
    #[cfg(target_os = "macos")]
    {
        !matches!(
            name,
            "capture_screen"
                | "perform_secondary_action"
                | "scroll"
                | "set_value"
                | "move_window"
        )
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = name;
        false
    }
}

pub fn tool_definitions() -> Vec<DesktopToolDef> {
    all_tool_definitions()
        .into_iter()
        .filter(|d| is_tool_supported_on_current_os(&d.name))
        .collect()
}

pub fn all_tool_definitions() -> Vec<DesktopToolDef> {
    vec![
        DesktopToolDef {
            name: "list_displays".into(),
            description: "Desktop monitor/display tool: list all active physical displays/screens on this computer (display id, primary status, virtual desktop bounds, work area, DPI, and scale_factor) plus overall virtual_bounds. All screen coordinates and bounds are physical pixels on the virtual desktop (which may include negative x/y), NOT logical DIPs.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "capture_screen".into(),
            description: "Desktop screen capture tool: capture a screenshot of a specific physical display (e.g. \"display-1\", \"display-2\", \"primary\") or the entire multi-monitor virtual desktop (\"all\" / omitted), returning display bounds, scale_factor, and physical-pixel metadata.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "display": { "type": "string", "description": "Display id (e.g. display-1, display-2), 1-based index, \"primary\", monitor device name, or \"all\"/omitted for the full virtual desktop" },
                    "max_image_edge": { "type": "integer", "minimum": 256, "description": "Max screenshot long edge in pixels (default 1280)" },
                    "image_format": { "type": "string", "enum": ["jpeg", "png"], "default": "jpeg", "description": "Screenshot encoding format (default jpeg)" },
                    "max_image_bytes": { "type": "integer", "minimum": 16384, "maximum": 2000000, "description": "Adaptive raw image byte budget (default 110000)" },
                    "region": {
                        "type": "object",
                        "description": "Optional crop rectangle in physical pixels relative to the captured display/virtual-desktop origin",
                        "properties": {
                            "x": { "type": "number" },
                            "y": { "type": "number" },
                            "width": { "type": "number", "minimum": 24 },
                            "height": { "type": "number", "minimum": 24 }
                        },
                        "required": ["x", "y", "width", "height"],
                        "additionalProperties": false
                    }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "list_apps".into(),
            description: "List running desktop GUI applications on this computer (name, PID, executable, window count, foreground status, and Windows Taskbar entries).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "list_windows".into(),
            description: "List an app's visible top-level and owned popup windows as JSON with window_id, title, physical-pixel bounds, display_id, scale_factor, and focus state. Returns empty `windows: []` when the app is running but has no windows on the requested display, or `[InvalidArgs]` for an unknown display.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, executable, window title, or PID" },
                    "display": { "type": "string", "description": "Optional display filter: display id (e.g. display-1), 1-based index, monitor device name, or \"primary\"" }
                },
                "required": ["app"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "get_app_state".into(),
            description: "Inspect a running desktop app window (by `app` and/or `window_id`): returns an indexed UI accessibility tree and/or an adaptive JPEG/PNG screenshot with scale metadata. For full-desktop or per-display screenshots, use `capture_screen`. Call this before element-targeted actions (Chrome renumbers indices after scrolling or navigation).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, Taskbar, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Specific window_id from list_windows (works even after the window title changes)" },
                    "include_ax": { "type": "boolean", "default": true, "description": "Include accessibility tree, focus, and selection" },
                    "include_screenshot": { "type": "boolean", "default": false, "description": "Capture and return a resized JPEG/PNG screen capture (default false to keep responses compact)" },
                    "text_limit": {
                        "anyOf": [
                            { "type": "integer", "minimum": 1 },
                            { "type": "string", "enum": ["max"] }
                        ],
                        "description": "Max characters per element text/value (default 500 or \"max\")"
                    },
                    "max_tree_nodes": { "type": "integer", "minimum": 1, "description": "Max accessibility nodes (default 1200)" },
                    "max_tree_depth": { "type": "integer", "minimum": 1, "description": "Max accessibility tree depth (default 64)" },
                    "max_image_edge": { "type": "integer", "minimum": 256, "description": "Max screenshot long edge in pixels (default 1280)" },
                    "image_format": { "type": "string", "enum": ["jpeg", "png"], "default": "jpeg", "description": "Screenshot encoding format (default jpeg for compact delivery)" },
                    "max_image_bytes": { "type": "integer", "minimum": 16384, "maximum": 2000000, "description": "Adaptive raw image byte budget (default 110000)" },
                    "region": {
                        "type": "object",
                        "description": "Optional crop rectangle in window-local pixels before encoding",
                        "properties": {
                            "x": { "type": "number" },
                            "y": { "type": "number" },
                            "width": { "type": "number", "minimum": 24 },
                            "height": { "type": "number", "minimum": 24 }
                        },
                        "required": ["x", "y", "width", "height"],
                        "additionalProperties": false
                    }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "query_elements".into(),
            description: "Search a running app's accessibility elements by text, role, or automation_id without rendering the full tree or taking a screenshot. Returns reusable element_index handles.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "text": { "type": "string", "description": "Match element name or value" },
                    "role": { "type": "string", "description": "Control role (e.g. Button, Edit, MenuItem, CheckBox)" },
                    "automation_id": { "type": "string", "description": "Exact UI AutomationId" },
                    "exact": { "type": "boolean", "default": false, "description": "Require exact text match instead of substring" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Max matches to return (default 20)" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "wait_for_state".into(),
            description: "Desktop UI tool: poll accessibility-only window state (no screenshots) until target text/role appears or disappears or the app UI tree settles.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id" },
                    "wait_for_text": { "type": "string", "description": "Substring to wait for in the accessibility tree" },
                    "wait_for_role": { "type": "string", "description": "Role name to wait for" },
                    "absent": { "type": "boolean", "default": false, "description": "Wait until matching text/role disappears" },
                    "settle_ms": { "type": "integer", "minimum": 50, "description": "Steady-tree settle window in ms when no text/role filter is given (default 150)" },
                    "timeout_ms": { "type": "integer", "minimum": 100, "maximum": 30000, "description": "Max wait duration in ms (default 5000)" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "click".into(),
            description: "Desktop mouse click tool: click a UI element by element_index/element_id, or click coordinates (x, y) in window-local pixels by default (coord_space=\"screen\" uses physical virtual-desktop pixels, which may include negative x/y, NOT DIPs; coord_space=\"screenshot\" uses image pixels). Auto-refreshes live window bounds before coordinate clicks.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Specific window_id from list_windows (works even after title changes)" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements (observation-scoped; falls back to element_index if both are provided)" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Element index from get_app_state or query_elements" },
                    "x": { "type": "number", "description": "X pixel coordinate (window-local by default; see coord_space)" },
                    "y": { "type": "number", "description": "Y pixel coordinate (window-local by default; see coord_space)" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen"], "default": "window", "description": "Coordinate space for (x, y): window (default, window-local physical px), screenshot (scaled/cropped image px), or screen (physical virtual-desktop px, may be negative, NOT DIPs)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID from get_app_state (required for coord_space=\"screenshot\" after a region crop)" },
                    "click_count": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Number of clicks (default 1)" },
                    "mouse_button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default left)" },
                    "click_method": { "type": "string", "enum": ["auto", "accessibility", "app_post", "global"], "description": "Click delivery method (default auto)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh: ax (default), full (AX + screenshot), or none" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "perform_secondary_action".into(),
            description: "Desktop UI tool: invoke an accessibility action on a window element (invoke, toggle, select, expand, collapse, focus, increment, decrement) with state verification.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows to target a specific window" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements (observation-scoped; falls back to element_index if both are provided)" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Element index" },
                    "action": { "type": "string", "enum": ["invoke", "toggle", "select", "expand", "collapse", "focus", "increment", "decrement"], "description": "Accessibility action name" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "scroll".into(),
            description: "Desktop mouse wheel tool: scroll a window UI element or coordinate (window-local pixels by default; coord_space=\"screen\" uses physical virtual-desktop pixels, NOT DIPs) up, down, left, or right by `pages` (~1 viewport page per unit; use 0.25 for small scrolls).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows to target a specific window" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"], "description": "Scroll direction" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements (observation-scoped; falls back to element_index if both are provided)" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Target element index" },
                    "x": { "type": "number", "description": "X pixel coordinate (window-local by default; if element target omitted)" },
                    "y": { "type": "number", "description": "Y pixel coordinate (window-local by default; if element target omitted)" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen"], "default": "window", "description": "Coordinate space for (x, y): window (default), screenshot, or screen (physical virtual-desktop px, NOT DIPs)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID from get_app_state (required for coord_space=\"screenshot\" after a region crop)" },
                    "pages": { "type": "number", "exclusiveMinimum": 0, "description": "Viewport pages to scroll (> 0, fractional supported, default 1)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["direction"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "drag".into(),
            description: "Desktop mouse drag tool: drag from (from_x, from_y) to (to_x, to_y) in window-local pixels by default (coord_space=\"screen\" uses physical virtual-desktop pixels, which may be negative, NOT DIPs). Verifies title-bar window drags and updates cached window bounds automatically; for exact multi-monitor window placement, prefer `move_window`.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows to target a specific window" },
                    "from_x": { "type": "number" },
                    "from_y": { "type": "number" },
                    "to_x": { "type": "number" },
                    "to_y": { "type": "number" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen"], "default": "window", "description": "Coordinate space for drag endpoints: window (default), screenshot, or screen (physical virtual-desktop px, NOT DIPs)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID from get_app_state (required for coord_space=\"screenshot\" after a region crop)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["from_x", "from_y", "to_x", "to_y"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "type_text".into(),
            description: "Desktop keyboard typing tool: type non-empty Unicode text into an app window's focused control or target element_index/element_id (uses global SendInput by default when enabled, with read-back verification; use set_value with \"\" to clear).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows to target a specific window" },
                    "text": { "type": "string", "minLength": 1, "description": "Non-empty literal text to type" },
                    "element_id": { "type": "string", "description": "Element ID to focus before typing (observation-scoped; falls back to element_index if both are provided)" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Optional element index to focus before typing" },
                    "key_method": { "type": "string", "enum": ["auto", "global"], "description": "Keyboard delivery method (default auto)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "press_key".into(),
            description: "Desktop keyboard shortcut tool: press a key or key combination (e.g. Return, Tab, Escape, Ctrl+A, Ctrl+L, F5) in the target app window. In `auto` mode, unmodified single keys use background-safe WM_KEYDOWN/WM_KEYUP window messages while modifier chords use global SendInput (when enabled); pass `key_method: \"global\"` to force global SendInput for single keys too.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows to target a specific window" },
                    "key": { "type": "string", "description": "Key or key-combination (xdotool or friendly syntax)" },
                    "key_method": { "type": "string", "enum": ["auto", "global"], "description": "Keyboard delivery method (default auto: WM_KEYDOWN/WM_KEYUP for single keys, global SendInput for modifier chords; pass `global` for global SendInput on single keys)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["key"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "set_value".into(),
            description: "Desktop app window UI value tool: programmatically set and verify an element's value via ValuePattern or RangeValuePattern (polls up to 600ms; empty string clears).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows to target a specific window" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements (observation-scoped; falls back to element_index if both are provided)" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Element index" },
                    "value": { "type": "string", "description": "Value to assign" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["value"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "focus_window".into(),
            description: "Restore if minimized and bring the target app window into the foreground.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"] }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "move_window".into(),
            description: "Exact window placement and optional resize in physical screen pixels on the virtual desktop (or relative to a `display` work area). Handles mixed-DPI monitor transitions and updates cached window bounds immediately.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "x": { "type": "integer", "description": "Target X in physical pixels (virtual desktop origin, or relative to `display` work area when `display` is set)" },
                    "y": { "type": "integer", "description": "Target Y in physical pixels (virtual desktop origin, or relative to `display` work area when `display` is set)" },
                    "width": { "type": "integer", "minimum": 120, "description": "Optional target window width in physical pixels" },
                    "height": { "type": "integer", "minimum": 80, "description": "Optional target window height in physical pixels" },
                    "display": { "type": "string", "description": "Optional target display id (e.g. display-2, primary); when set, (x, y) is offset from that display's work_area origin" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }),
        },
    ]
}

fn req_str(args: &Value, key: &str) -> Result<String, DesktopError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| DesktopError::invalid_args(format!("Missing required argument `{key}`")))
}

fn req_app_or_window(args: &Value) -> Result<(String, Option<i64>), DesktopError> {
    let app = opt_str(args, "app").unwrap_or_default();
    let window_id = opt_i64(args, "window_id")?;
    if app.is_empty() && window_id.is_none() {
        return Err(DesktopError::invalid_args(
            "Provide `app` or `window_id`",
        ));
    }
    Ok((app, window_id))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn opt_usize(args: &Value, key: &str) -> Result<Option<usize>, DesktopError> {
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

fn opt_i64(args: &Value, key: &str) -> Result<Option<i64>, DesktopError> {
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

fn opt_f64(args: &Value, key: &str) -> Result<Option<f64>, DesktopError> {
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

fn parse_text_limit(args: &Value) -> Result<TextLimit, DesktopError> {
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

fn snapshot_to_result(
    snap: crate::model::AppSnapshot,
    extra_prefix: Option<&ActionReceipt>,
) -> DesktopToolResult {
    let mut text = String::new();
    if let Some(r) = extra_prefix {
        text.push_str(&r.message);
        text.push_str("\n\n");
    }
    text.push_str(&format_snapshot_header(&snap));

    let mut content = vec![DesktopContent::Text(text)];
    if let Some(b64) = snap.screenshot_base64 {
        let mime_type = snap
            .image_meta
            .as_ref()
            .map(|m| m.mime_type.clone())
            .unwrap_or_else(|| "image/jpeg".to_string());
        content.push(DesktopContent::Image {
            data: b64,
            mime_type,
        });
    }

    let structured = extra_prefix.map(|r| {
        json!({
            "delivery": r.delivery,
            "via": r.via,
            "window_id": r.window_id,
        })
    });

    DesktopToolResult {
        content,
        is_error: false,
        structured_content: structured,
    }
}

async fn finish_action(
    app: String,
    mut receipt: ActionReceipt,
    mode: ReturnStateMode,
    cfg: DesktopConfig,
    session: Arc<SessionStore>,
) -> DesktopToolResult {
    if mode == ReturnStateMode::None {
        return DesktopToolResult {
            content: vec![DesktopContent::Text(receipt.message.clone())],
            is_error: false,
            structured_content: Some(json!({
                "delivery": receipt.delivery,
                "via": receipt.via,
                "window_id": receipt.window_id,
            })),
        };
    }

    let include_screenshot = mode == ReturnStateMode::Full;
    let make_params = |with_shot: bool| GetStateParams {
        app: app.clone(),
        window_id: Some(receipt.window_id),
        include_ax: true,
        include_screenshot: with_shot,
        text_limit: TextLimit::Default500,
        max_tree_nodes: 1200,
        max_tree_depth: 64,
        max_image_edge: cfg.default_max_image_edge,
        image_format: ImageFormat::Jpeg,
        max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
        region: None,
    };

    if receipt.settle_after_action {
        tokio::time::sleep(Duration::from_millis(140)).await;
        let deadline = Instant::now() + Duration::from_millis(700);
        let mut saw_change = receipt.pre_action_tree_hash.is_none();
        let mut prev_hash: Option<u64> = None;
        let mut last_snap: Option<crate::model::AppSnapshot> = None;
        loop {
            let want_shot = include_screenshot && Instant::now() + Duration::from_millis(90) >= deadline;
            let p = make_params(want_shot);
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::get_app_state(&p, &s2)).await {
                Ok(Ok(snap)) => {
                    let h = snap.tree_hash;
                    if receipt
                        .pre_action_tree_hash
                        .is_some_and(|bh| bh != h)
                    {
                        saw_change = true;
                    }
                    let settled = (saw_change && prev_hash == Some(h)) || Instant::now() >= deadline;
                    if settled {
                        if !saw_change {
                            receipt.message.push_str(
                                " (Note: viewport tree did not visibly change within 700ms; state may still lag — re-read with `get_app_state` if needed.)",
                            );
                        }
                        if include_screenshot && snap.screenshot_base64.is_none() {
                            let p2 = make_params(true);
                            let s3 = Arc::clone(&session);
                            if let Ok(Ok(shot_snap)) = tokio::task::spawn_blocking(move || backend::get_app_state(&p2, &s3)).await {
                                return snapshot_to_result(shot_snap, Some(&receipt));
                            }
                        }
                        return snapshot_to_result(snap, Some(&receipt));
                    }
                    prev_hash = Some(h);
                    last_snap = Some(snap);
                }
                Ok(Err(err)) => {
                    if let Some(snap) = last_snap {
                        return snapshot_to_result(snap, Some(&receipt));
                    }
                    return DesktopToolResult {
                        content: vec![DesktopContent::Text(format!(
                            "{}\n\nNote: post-action refresh failed: {}",
                            receipt.message, err.message
                        ))],
                        is_error: false,
                        structured_content: Some(json!({
                            "delivery": receipt.delivery,
                            "via": receipt.via,
                            "window_id": receipt.window_id,
                            "observation_error": err.message,
                        })),
                    };
                }
                Err(join_err) => {
                    return DesktopToolResult::from_error(&DesktopError::action_failed(format!(
                        "Worker join error: {join_err}"
                    )))
                }
            }
            tokio::time::sleep(Duration::from_millis(90)).await;
        }
    }

    let params = make_params(include_screenshot);
    let s2 = Arc::clone(&session);
    match tokio::task::spawn_blocking(move || backend::get_app_state(&params, &s2)).await {
        Ok(Ok(snap)) => {
            if receipt.allow_hash_verification
                && receipt.delivery == DeliveryStatus::DeliveredUnverified
                && snap.tree_hash != 0
                && receipt.pre_action_tree_hash.is_some_and(|bh| bh != snap.tree_hash)
            {
                receipt.delivery = DeliveryStatus::DeliveredVerified;
            }
            snapshot_to_result(snap, Some(&receipt))
        }
        Ok(Err(err)) => DesktopToolResult {
            content: vec![DesktopContent::Text(format!(
                "{}\n\nNote: post-action refresh failed: {}",
                receipt.message, err.message
            ))],
            is_error: false,
            structured_content: Some(json!({
                "delivery": receipt.delivery,
                "via": receipt.via,
                "window_id": receipt.window_id,
                "observation_error": err.message,
            })),
        },
        Err(join_err) => DesktopToolResult::from_error(&DesktopError::action_failed(format!(
            "Worker join error: {join_err}"
        ))),
    }
}

pub async fn execute_tool(
    tool_name: &str,
    args: Value,
    cfg: DesktopConfig,
    session: Arc<SessionStore>,
) -> DesktopToolResult {
    match tool_name {
        "list_displays" => {
            let res = tokio::task::spawn_blocking(backend::list_displays).await;
            match res {
                Ok(Ok(layout)) => {
                    let body = serde_json::to_string_pretty(&json!({
                        "coordinate_space": "physical_screen_pixels",
                        "coordinate_note": "All display bounds, work_area, virtual_bounds, and coord_space=\"screen\" coordinates are physical pixels on the virtual desktop (which may include negative x/y on monitors left of or above the primary display), NOT logical DIPs.",
                        "virtual_bounds": layout.virtual_bounds,
                        "displays": layout.displays,
                    }))
                    .unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "capture_screen" => {
            let display = opt_str(&args, "display");
            let max_image_edge = args
                .get("max_image_edge")
                .and_then(|v| v.as_u64())
                .map(|v| (v as u32).clamp(256, 4096))
                .unwrap_or(cfg.default_max_image_edge);
            let image_format = match ImageFormat::parse(opt_str(&args, "image_format").as_deref()) {
                Ok(f) => f,
                Err(e) => return DesktopToolResult::from_error(&DesktopError::invalid_args(e.to_string())),
            };
            let max_image_bytes = args
                .get("max_image_bytes")
                .and_then(|v| v.as_u64())
                .map(|v| (v as usize).clamp(16_384, 2_000_000))
                .unwrap_or(DEFAULT_MAX_IMAGE_BYTES);
            let region = if let Some(reg_val) = args.get("region").filter(|v| !v.is_null()) {
                let (Some(x), Some(y), Some(w), Some(h)) = (
                    reg_val.get("x").and_then(|v| v.as_f64()),
                    reg_val.get("y").and_then(|v| v.as_f64()),
                    reg_val.get("width").and_then(|v| v.as_f64()),
                    reg_val.get("height").and_then(|v| v.as_f64()),
                ) else {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`region` requires finite numeric `x`, `y`, `width`, and `height`",
                    ));
                };
                if w < 24.0 || h < 24.0 {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`region` width and height must be >= 24",
                    ));
                }
                Some(Rect { x, y, width: w, height: h })
            } else {
                None
            };
            let params = CaptureScreenParams {
                display,
                max_image_edge,
                image_format,
                max_image_bytes,
                region,
            };
            match tokio::task::spawn_blocking(move || backend::capture_screen(&params)).await {
                Ok(Ok(cap)) => {
                    let meta_text = serde_json::to_string_pretty(&json!({
                        "display_id": cap.display_id,
                        "coordinate_space": "physical_screen_pixels",
                        "coordinate_note": "Bounds and screen coordinates are physical pixels on the virtual desktop (may include negative x/y), NOT logical DIPs.",
                        "bounds": cap.bounds,
                        "scale_factor": cap.scale_factor,
                        "image": cap.image_meta,
                        "displays": cap.displays,
                    }))
                    .unwrap_or_else(|_| "{}".into());
                    DesktopToolResult {
                        content: vec![
                            DesktopContent::Text(meta_text),
                            DesktopContent::Image {
                                data: cap.screenshot_base64,
                                mime_type: cap.image_meta.mime_type,
                            },
                        ],
                        is_error: false,
                        structured_content: None,
                    }
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "list_apps" => {
            let res = tokio::task::spawn_blocking(backend::list_apps).await;
            match res {
                Ok(Ok(apps)) => {
                    let body = serde_json::to_string_pretty(&json!({ "apps": apps }))
                        .unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "list_windows" => {
            let app = match req_str(&args, "app") {
                Ok(a) => a,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let display = opt_str(&args, "display");
            let display_copy = display.clone();
            let app_copy = app.clone();
            let res = tokio::task::spawn_blocking(move || backend::list_windows(&app, display.as_deref())).await;
            match res {
                Ok(Ok(windows)) => {
                    let val = if windows.is_empty() {
                        if let Some(d) = display_copy {
                            json!({
                                "windows": windows,
                                "display": d,
                                "note": format!("`{app_copy}` has no visible windows on `{d}`.")
                            })
                        } else {
                            json!({ "windows": windows })
                        }
                    } else {
                        json!({ "windows": windows })
                    };
                    let body = serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "get_app_state" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let include_ax = args.get("include_ax").and_then(|v| v.as_bool()).unwrap_or(true);
            let include_screenshot = args
                .get("include_screenshot")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !include_ax && !include_screenshot {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "At least one of `include_ax` or `include_screenshot` must be true",
                ));
            }
            let text_limit = match parse_text_limit(&args) {
                Ok(t) => t,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let max_tree_nodes = match opt_usize(&args, "max_tree_nodes") {
                Ok(Some(n)) if n >= 1 => n.min(5000),
                Ok(Some(_)) => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`max_tree_nodes` must be >= 1",
                    ))
                }
                Ok(None) => 1200,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let max_tree_depth = match opt_usize(&args, "max_tree_depth") {
                Ok(Some(d)) if d >= 1 => d.min(128),
                Ok(Some(_)) => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`max_tree_depth` must be >= 1",
                    ))
                }
                Ok(None) => 64,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let max_image_edge = args
                .get("max_image_edge")
                .and_then(|v| v.as_u64())
                .map(|v| (v as u32).clamp(256, 4096))
                .unwrap_or(cfg.default_max_image_edge);
            let image_format = match ImageFormat::parse(opt_str(&args, "image_format").as_deref()) {
                Ok(f) => f,
                Err(e) => return DesktopToolResult::from_error(&DesktopError::invalid_args(e.to_string())),
            };
            let max_image_bytes = args
                .get("max_image_bytes")
                .and_then(|v| v.as_u64())
                .map(|v| (v as usize).clamp(16_384, 2_000_000))
                .unwrap_or(DEFAULT_MAX_IMAGE_BYTES);
            let region = if let Some(reg_val) = args.get("region").filter(|v| !v.is_null()) {
                let Some(obj) = reg_val.as_object() else {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`region` must be an object with x, y, width, height",
                    ));
                };
                let (Some(rx), Some(ry), Some(rw), Some(rh)) = (
                    obj.get("x").and_then(|v| v.as_f64()),
                    obj.get("y").and_then(|v| v.as_f64()),
                    obj.get("width").and_then(|v| v.as_f64()),
                    obj.get("height").and_then(|v| v.as_f64()),
                ) else {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`region` requires finite numeric x, y, width, height",
                    ));
                };
                if rw < 24.0 || rh < 24.0 {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`region` width and height must be >= 24",
                    ));
                }
                Some(Rect {
                    x: rx,
                    y: ry,
                    width: rw,
                    height: rh,
                })
            } else {
                None
            };

            let params = GetStateParams {
                app,
                window_id,
                include_ax,
                include_screenshot,
                text_limit,
                max_tree_nodes,
                max_tree_depth,
                max_image_edge,
                image_format,
                max_image_bytes,
                region,
            };
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::get_app_state(&params, &s2)).await {
                Ok(Ok(snap)) => snapshot_to_result(snap, None),
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "query_elements" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let limit = match opt_usize(&args, "limit") {
                Ok(Some(n)) => n.clamp(1, 100),
                Ok(None) => 20,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = QueryParams {
                app,
                window_id,
                text: opt_str(&args, "text"),
                role: opt_str(&args, "role"),
                automation_id: opt_str(&args, "automation_id"),
                exact: args.get("exact").and_then(|v| v.as_bool()).unwrap_or(false),
                limit,
            };
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::query_elements(&params, &s2)).await {
                Ok(Ok(res)) => {
                    let wb = res.window_bounds;
                    let matches_json: Vec<Value> = res
                        .matches
                        .into_iter()
                        .map(|m| {
                            let mut val = serde_json::to_value(&m).unwrap_or(Value::Null);
                            if let (Some(obj), Some(b)) = (val.as_object_mut(), m.bounds) {
                                obj.insert(
                                    "bounds".into(),
                                    json!({
                                        "x": (b.x - wb.x).round(),
                                        "y": (b.y - wb.y).round(),
                                        "width": b.width.round(),
                                        "height": b.height.round(),
                                    }),
                                );
                                obj.insert(
                                    "screen_bounds".into(),
                                    json!({
                                        "x": b.x,
                                        "y": b.y,
                                        "width": b.width,
                                        "height": b.height,
                                    }),
                                );
                            }
                            val
                        })
                        .collect();
                    let body = serde_json::to_string_pretty(&json!({
                        "app": res.app_name,
                        "pid": res.pid,
                        "window_id": res.window_id,
                        "coordinate_space": "window_local",
                        "window_bounds": res.window_bounds,
                        "visited_nodes": res.visited_nodes,
                        "truncated": res.truncated,
                        "matches": matches_json,
                    }))
                    .unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "wait_for_state" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let wait_for_text = opt_str(&args, "wait_for_text");
            let wait_for_role = opt_str(&args, "wait_for_role");
            let absent = args.get("absent").and_then(|v| v.as_bool()).unwrap_or(false);
            let settle_ms = args
                .get("settle_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(150)
                .clamp(50, 5000);
            let timeout_ms = args
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(5000)
                .clamp(100, 30_000);

            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut last_hash: Option<u64> = None;
            let mut steady_since = Instant::now();

            loop {
                let params = GetStateParams {
                    app: app.clone(),
                    window_id,
                    include_ax: true,
                    include_screenshot: false,
                    text_limit: TextLimit::Default500,
                    max_tree_nodes: 1200,
                    max_tree_depth: 64,
                    max_image_edge: cfg.default_max_image_edge,
                    image_format: ImageFormat::Jpeg,
                    max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
                    region: None,
                };
                let s2 = Arc::clone(&session);
                let snap = match tokio::task::spawn_blocking(move || backend::get_app_state(&params, &s2)).await {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => return DesktopToolResult::from_error(&e),
                    Err(e) => return DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
                };

                let has_filter = wait_for_text.is_some() || wait_for_role.is_some();
                if has_filter {
                    let matched = snap.elements.iter().any(|el| {
                        let role_ok = wait_for_role
                            .as_deref()
                            .map(|r| el.role.eq_ignore_ascii_case(r))
                            .unwrap_or(true);
                        let text_ok = wait_for_text
                            .as_deref()
                            .map(|t| {
                                let tl = t.to_ascii_lowercase();
                                el.name.to_ascii_lowercase().contains(&tl)
                                    || el
                                        .value
                                        .as_deref()
                                        .map(|v| v.to_ascii_lowercase().contains(&tl))
                                        .unwrap_or(false)
                            })
                            .unwrap_or(true);
                        role_ok && text_ok
                    });
                    if (!absent && matched) || (absent && !matched) {
                        return snapshot_to_result(snap, None);
                    }
                } else {
                    if last_hash == Some(snap.tree_hash) {
                        if steady_since.elapsed() >= Duration::from_millis(settle_ms) {
                            return snapshot_to_result(snap, None);
                        }
                    } else {
                        last_hash = Some(snap.tree_hash);
                        steady_since = Instant::now();
                    }
                }

                if Instant::now() >= deadline {
                    return DesktopToolResult::from_error(&DesktopError::action_failed(format!(
                        "Timed out after {timeout_ms}ms waiting for state in `{app}`"
                    )));
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        "click" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let x = match opt_f64(&args, "x") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let y = match opt_f64(&args, "y") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            if (element_index.is_some() || element_id.is_some()) && (x.is_some() || y.is_some()) {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide either an element target (`element_id`/`element_index`) or coordinates (`x`/`y`), not both.",
                ));
            }
            let coord_space = match CoordSpace::parse(opt_str(&args, "coord_space").as_deref()) {
                Ok(cs) => cs,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let screenshot_id = opt_str(&args, "screenshot_id");
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let click_count = match args.get("click_count").filter(|v| !v.is_null()) {
                None => 1,
                Some(v) => match v.as_u64() {
                    Some(n @ 1..=3) => n as u32,
                    _ => {
                        return DesktopToolResult::from_error(&DesktopError::invalid_args(
                            "`click_count` must be an integer between 1 and 3",
                        ))
                    }
                },
            };
            let mouse_button = opt_str(&args, "mouse_button")
                .unwrap_or_else(|| "left".into())
                .to_ascii_lowercase();
            if !matches!(mouse_button.as_str(), "left" | "right" | "middle") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`mouse_button` must be `left`, `right`, or `middle` (got `{mouse_button}`)"
                )));
            }
            let click_method = opt_str(&args, "click_method")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase();
            if !matches!(
                click_method.as_str(),
                "auto" | "accessibility" | "app_post" | "global"
            ) {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`click_method` must be `auto`, `accessibility`, `app_post`, or `global` (got `{click_method}`)"
                )));
            }
            let params = ClickParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                x,
                y,
                coord_space,
                screenshot_id,
                click_count,
                mouse_button,
                click_method,
            };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::click(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "perform_secondary_action" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(Some(v)) => v,
                Ok(None) if element_id.is_some() => 0,
                _ => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "Provide `element_id` or `element_index`",
                    ))
                }
            };
            let action = match req_str(&args, "action") {
                Ok(a) => a,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = SecondaryActionParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                action,
            };
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::perform_secondary_action(&params, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "scroll" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let direction = match req_str(&args, "direction") {
                Ok(d) => d,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let x = match opt_f64(&args, "x") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let y = match opt_f64(&args, "y") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            if (element_index.is_some() || element_id.is_some()) && (x.is_some() || y.is_some()) {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide either an element target (`element_id`/`element_index`) or coordinates (`x`/`y`), not both.",
                ));
            }
            let coord_space = match CoordSpace::parse(opt_str(&args, "coord_space").as_deref()) {
                Ok(cs) => cs,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let screenshot_id = opt_str(&args, "screenshot_id");
            let pages = match opt_f64(&args, "pages") {
                Ok(Some(p)) if p > 0.0 => p,
                Ok(Some(_)) => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`pages` must be greater than 0",
                    ))
                }
                Ok(None) => 1.0,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = ScrollParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                x,
                y,
                coord_space,
                screenshot_id,
                direction,
                pages,
            };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::scroll(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "drag" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let (Some(from_x), Some(from_y), Some(to_x), Some(to_y)) = (
                opt_f64(&args, "from_x").ok().flatten(),
                opt_f64(&args, "from_y").ok().flatten(),
                opt_f64(&args, "to_x").ok().flatten(),
                opt_f64(&args, "to_y").ok().flatten(),
            ) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required numeric coordinates `from_x`, `from_y`, `to_x`, `to_y`",
                ));
            };
            let coord_space = match CoordSpace::parse(opt_str(&args, "coord_space").as_deref()) {
                Ok(cs) => cs,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let screenshot_id = opt_str(&args, "screenshot_id");
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = DragParams {
                app: app.clone(),
                window_id,
                from_x,
                from_y,
                to_x,
                to_y,
                coord_space,
                screenshot_id,
            };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::drag(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "type_text" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let Some(text) = args.get("text").and_then(|v| v.as_str()).map(ToString::to_string) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required argument `text`",
                ));
            };
            if text.is_empty() {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "`text` must not be empty; use `set_value` with \"\" to clear a field.",
                ));
            }
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let key_method = opt_str(&args, "key_method")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase();
            if !matches!(key_method.as_str(), "auto" | "global") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`key_method` must be `auto` or `global` (got `{key_method}`)"
                )));
            }
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = TypeTextParams {
                app: app.clone(),
                window_id,
                text,
                element_index,
                element_id,
                key_method,
            };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::type_text(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "press_key" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let key = match req_str(&args, "key") {
                Ok(k) => k,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let key_method = opt_str(&args, "key_method")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase();
            if !matches!(key_method.as_str(), "auto" | "global") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`key_method` must be `auto` or `global` (got `{key_method}`)"
                )));
            }
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = PressKeyParams {
                app: app.clone(),
                window_id,
                key,
                key_method,
            };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::press_key(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "set_value" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(Some(v)) => v,
                Ok(None) if element_id.is_some() => 0,
                _ => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "Provide `element_id` or `element_index`",
                    ))
                }
            };
            let Some(value) = args.get("value").and_then(|v| v.as_str()).map(ToString::to_string) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required argument `value`",
                ));
            };
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = SetValueParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                value,
            };
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::set_value(&params, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "focus_window" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = FocusWindowParams { app: app.clone(), window_id };
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::focus_window(&params, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "move_window" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let Some(x) = args.get("x").and_then(|v| v.as_i64()) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required integer `x`",
                ));
            };
            let Some(y) = args.get("y").and_then(|v| v.as_i64()) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required integer `y`",
                ));
            };
            let width = args
                .get("width")
                .and_then(|v| v.as_i64())
                .map(|w| w.max(120) as i32);
            let height = args
                .get("height")
                .and_then(|v| v.as_i64())
                .map(|h| h.max(80) as i32);
            let display = opt_str(&args, "display");
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = MoveWindowParams {
                app: app.clone(),
                window_id,
                x: x as i32,
                y: y as i32,
                width,
                height,
                display,
            };
            let s2 = Arc::clone(&session);
            match tokio::task::spawn_blocking(move || backend::move_window(&params, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        other => DesktopToolResult::from_error(&DesktopError::not_supported(format!(
            "Unknown Desktop Pilot tool `{other}`"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_16_tools_have_strict_object_schemas_and_global_default_on() {
        let defs = all_tool_definitions();
        assert_eq!(defs.len(), 16);
        for d in defs {
            assert_eq!(d.input_schema["type"], "object");
            assert_eq!(d.input_schema["additionalProperties"], false);
            assert!(!d.description.trim().is_empty());
        }
        let os_defs = tool_definitions();
        #[cfg(target_os = "windows")]
        assert_eq!(os_defs.len(), 16);
        #[cfg(target_os = "linux")]
        assert_eq!(os_defs.len(), 13);
        #[cfg(target_os = "macos")]
        assert_eq!(os_defs.len(), 11);

        let default_cfg = DesktopConfig::from_env_map(&std::collections::BTreeMap::new());
        assert!(default_cfg.allow_global_input);
        let mut disabled_map = std::collections::BTreeMap::new();
        disabled_map.insert("WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT".into(), "0".into());
        let disabled_cfg = DesktopConfig::from_env_map(&disabled_map);
        assert!(!disabled_cfg.allow_global_input);
    }

    #[tokio::test]
    async fn rejects_invalid_args_and_both_observation_flags_false() {
        let svc_session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();

        let r1 = execute_tool(
            "get_app_state",
            json!({"app": "Notepad", "include_ax": false, "include_screenshot": false}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r1.is_error);
        assert_eq!(r1.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r2 = execute_tool(
            "click",
            json!({"app": "NonExistentAppXYZ123", "x": 10, "y": 10, "click_method": "global"}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r2.is_error);

        let r3 = execute_tool(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10, "click_count": 4}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r3.is_error);
        assert_eq!(r3.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r4 = execute_tool(
            "type_text",
            json!({"app": "Notepad", "text": ""}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r4.is_error);
        assert_eq!(r4.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r5 = execute_tool(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10, "coord_space": "bogus"}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r5.is_error);
        assert_eq!(r5.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r6 = execute_tool(
            "click",
            json!({"app": "Notepad", "element_index": 1, "x": 10, "y": 10}),
            cfg,
            svc_session,
        )
        .await;
        assert!(r6.is_error);
        assert_eq!(r6.structured_content.unwrap()["code"], "INVALID_ARGS");

        let get_def = all_tool_definitions()
            .into_iter()
            .find(|d| d.name == "get_app_state")
            .unwrap();
        assert_eq!(get_def.input_schema["properties"]["include_screenshot"]["default"], false);

        for action_tool in [
            "click",
            "perform_secondary_action",
            "scroll",
            "drag",
            "type_text",
            "press_key",
            "set_value",
        ] {
            let def = all_tool_definitions()
                .into_iter()
                .find(|d| d.name == action_tool)
                .unwrap();
            assert!(
                def.input_schema["properties"].get("window_id").is_some(),
                "{action_tool} missing window_id"
            );
        }
        for coord_tool in ["click", "scroll", "drag"] {
            let def = all_tool_definitions()
                .into_iter()
                .find(|d| d.name == coord_tool)
                .unwrap();
            assert!(
                def.input_schema["properties"].get("screenshot_id").is_some(),
                "{coord_tool} missing screenshot_id"
            );
        }

        let pk_def = all_tool_definitions()
            .into_iter()
            .find(|d| d.name == "press_key")
            .unwrap();
        assert!(pk_def.description.contains("WM_KEYDOWN/WM_KEYUP"));
        assert!(pk_def.description.contains("SendInput"));

        let r7 = execute_tool(
            "scroll",
            json!({"app": "Notepad", "direction": "down", "x": 10, "y": 10, "pages": 0}),
            DesktopConfig::default(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(r7.is_error);
        assert_eq!(r7.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r8 = execute_tool(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10, "mouse_button": "side"}),
            DesktopConfig::default(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(r8.is_error);
        assert_eq!(r8.structured_content.unwrap()["code"], "INVALID_ARGS");
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn live_windows_list_apps_smoke_is_safe_and_non_destructive() {
        let svc_session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();
        let res = execute_tool("list_apps", json!({}), cfg, svc_session).await;
        assert!(!res.is_error);
        let DesktopContent::Text(ref txt) = res.content[0] else {
            panic!("Expected text output");
        };
        let parsed: Value = serde_json::from_str(txt).unwrap();
        assert!(parsed.get("apps").and_then(|v| v.as_array()).is_some());

        let svc_session2 = Arc::new(SessionStore::new());
        let d_res = execute_tool("list_displays", json!({}), DesktopConfig::default(), svc_session2).await;
        assert!(!d_res.is_error);
        let DesktopContent::Text(ref d_txt) = d_res.content[0] else {
            panic!("Expected text output");
        };
        let d_parsed: Value = serde_json::from_str(d_txt).unwrap();
        assert_eq!(d_parsed["coordinate_space"], "physical_screen_pixels");
        assert!(d_parsed["coordinate_note"].as_str().unwrap().contains("negative"));
        assert!(!d_parsed["displays"].as_array().unwrap().is_empty());
        assert!(d_parsed["virtual_bounds"]["width"].as_f64().unwrap() > 0.0);

        let cap_res = execute_tool(
            "capture_screen",
            json!({"display": "primary", "max_image_edge": 512}),
            DesktopConfig::default(),
            Arc::new(SessionStore::new()),
        )
        .await;
        if cap_res.is_error {
            assert_eq!(
                cap_res.structured_content.as_ref().and_then(|v| v["code"].as_str()),
                Some("STATE_UNAVAILABLE")
            );
        } else {
            assert_eq!(cap_res.content.len(), 2);
        }
    }
}
