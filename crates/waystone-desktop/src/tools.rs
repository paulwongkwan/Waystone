use serde_json::{json, Value};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::backend::{
    self, AnnotateAction, AnnotateParams, AnnotationItem, CaptureScreenParams, ClickParams,
    DesktopConfig, DragParams, FocusWindowParams, GetStateParams, HoverParams, MoveWindowParams,
    PressKeyParams, QueryParams, ScrollParams, SecondaryActionParams, SetValueParams,
    TypeTextParams,
};
use crate::image_enc::{ImageFormat, DEFAULT_MAX_IMAGE_BYTES};
use crate::keys::Modifier;
use crate::model::{
    format_snapshot_header, ActionReceipt, CoordSpace, DeliveryStatus, DesktopContent,
    DesktopError, DesktopToolDef, DesktopToolResult, Rect, ReturnStateMode, TextLimit,
};
use crate::overlay_render::AnnotationShape;
use crate::session::SessionStore;

type BoxedDesktopJob = Box<dyn FnOnce() + Send + 'static>;
static DESKTOP_WORKER: Mutex<Option<mpsc::Sender<BoxedDesktopJob>>> = Mutex::new(None);
static ALL_TOOLS: OnceLock<Vec<DesktopToolDef>> = OnceLock::new();

/// Run blocking desktop/UIA/GDI work on a warm single worker thread that auto-exits after 30s idle.
/// Keeping one thread preserves thread-local COM/UIA caches while ensuring 0 idle background threads.
async fn run_desktop_blocking<F, R>(f: F) -> Result<R, String>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (res_tx, res_rx) = tokio::sync::oneshot::channel();
    let job: BoxedDesktopJob = Box::new(move || {
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let _ = res_tx.send(out);
    });

    {
        let mut guard = DESKTOP_WORKER
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut pending = Some(job);
        if let Some(ref tx) = *guard {
            if let Some(j) = pending.take() {
                if let Err(mpsc::SendError(returned)) = tx.send(j) {
                    pending = Some(returned);
                }
            }
        }
        if let Some(j) = pending {
            let (tx, rx) = mpsc::channel::<BoxedDesktopJob>();
            std::thread::Builder::new()
                .name("waystone-desktop-worker".into())
                .spawn(move || {
                    while let Ok(task) = rx.recv_timeout(Duration::from_secs(30)) {
                        task();
                    }
                })
                .map_err(|e| format!("Failed to spawn desktop worker: {e}"))?;
            tx.send(j)
                .map_err(|_| "Desktop worker channel closed immediately".to_string())?;
            *guard = Some(tx);
        }
    }

    match res_rx.await {
        Ok(Ok(val)) => Ok(val),
        Ok(Err(_)) => Err("Desktop worker panicked".to_string()),
        Err(_) => Err("Desktop worker dropped result".to_string()),
    }
}

pub fn is_tool_supported_on_current_os(name: &str) -> bool {
    let _ = name;
    cfg!(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux"
    ))
}

pub fn tool_definitions() -> Vec<DesktopToolDef> {
    all_tool_definitions()
        .into_iter()
        .filter(|d| is_tool_supported_on_current_os(&d.name))
        .collect()
}

pub fn all_tool_definitions() -> Vec<DesktopToolDef> {
    ALL_TOOLS.get_or_init(|| vec![
        DesktopToolDef {
            name: "list_displays".into(),
            description: "Desktop display tool: list physical displays/screens, virtual bounds, work areas, DPI, and scale_factor in physical screen pixels.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "capture_screen".into(),
            description: "Capture a screenshot of a physical display or full multi-monitor virtual desktop.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "display": { "type": "string", "description": "Display id (e.g. display-1), 1-based index, \"primary\", device name, or \"all\"/omitted" },
                    "max_image_edge": { "type": "integer", "minimum": 256, "description": "Max screenshot long edge in pixels (default 1280)" },
                    "image_format": { "type": "string", "enum": ["jpeg", "png"], "default": "jpeg", "description": "Screenshot encoding format (default jpeg)" },
                    "max_image_bytes": { "type": "integer", "minimum": 16384, "maximum": 2000000, "description": "Adaptive raw image byte budget (default 110000)" },
                    "since_image_hash": { "type": "string", "description": "Previous image_hash to check for visual changes" },
                    "only_if_changed": { "type": "boolean", "default": false, "description": "Return unchanged: true when since_image_hash matches" },
                    "private_app": { "type": "string", "description": "Optional app name/title/PID to isolate (compositing only that app's windows onto black)" },
                    "region": {
                        "type": "object",
                        "description": "Optional crop rectangle in physical pixels relative to the captured origin",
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
            description: "List running desktop GUI applications (name, PID, executable, window count, focus, Taskbar).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "list_windows".into(),
            description: "List an app's visible top-level and owned popup windows with window_id, title, bounds, display_id, scale_factor, and focus state.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, executable, window title, or PID" },
                    "display": { "type": "string", "description": "Optional display filter: display id, 1-based index, device name, or \"primary\"" }
                },
                "required": ["app"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "get_app_state".into(),
            description: "Inspect a desktop app window: returns an indexed UI accessibility tree and/or resized screenshot with scale metadata.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, Taskbar, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Specific window_id from list_windows" },
                    "include_ax": { "type": "boolean", "default": true, "description": "Include accessibility tree, focus, and selection" },
                    "include_screenshot": { "type": "boolean", "default": false, "description": "Capture and return a resized screenshot (default false)" },
                    "interactive_only": { "type": "boolean", "default": false, "description": "Omit non-interactive static/container nodes to save tokens" },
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
                    "image_format": { "type": "string", "enum": ["jpeg", "png"], "default": "jpeg", "description": "Screenshot format (default jpeg)" },
                    "max_image_bytes": { "type": "integer", "minimum": 16384, "maximum": 2000000, "description": "Adaptive raw image byte budget (default 110000)" },
                    "since_tree_hash": {
                        "anyOf": [
                            { "type": "integer" },
                            { "type": "string" }
                        ],
                        "description": "Previous tree_hash for delta/unchanged checks"
                    },
                    "since_image_hash": { "type": "string", "description": "Previous image_hash for delta/unchanged checks" },
                    "only_if_changed": { "type": "boolean", "default": false, "description": "Return unchanged: true when hashes match" },
                    "private_window_only": { "type": "boolean", "default": false, "description": "Capture only the target window surface without occluding windows" },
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
            description: "Search an app window's accessibility elements by text, role, or automation_id without rendering the full tree.".into(),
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
            description: "Desktop UI tool: poll accessibility-only window state until target text/role appears, disappears, or settles.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id" },
                    "wait_for_text": { "type": "string", "description": "Substring to wait for in the accessibility tree" },
                    "wait_for_role": { "type": "string", "description": "Role name to wait for" },
                    "absent": { "type": "boolean", "default": false, "description": "Wait until matching text/role disappears" },
                    "settle_ms": { "type": "integer", "minimum": 50, "description": "Steady-tree settle window in ms (default 150)" },
                    "timeout_ms": { "type": "integer", "minimum": 100, "maximum": 30000, "description": "Max wait duration in ms (default 5000)" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "click".into(),
            description: "Desktop mouse click: click an element by element_index/element_id or coordinates (x, y; window-local physical px by default).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Specific window_id from list_windows" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Element index from get_app_state or query_elements" },
                    "x": { "type": "number", "description": "X coordinate" },
                    "y": { "type": "number", "description": "Y coordinate" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space: window (default), normalized (0..=1000), screenshot, or screen (physical desktop px)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID from get_app_state (required for region-cropped screenshot coords)" },
                    "click_count": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Number of clicks (default 1)" },
                    "mouse_button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default left)" },
                    "click_method": { "type": "string", "enum": ["auto", "accessibility", "app_post", "global"], "description": "Click delivery method (default auto)" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional modifier keys held during click" },
                    "verify_patch": { "type": "boolean", "description": "Verify 16x16 visual patch matches cached screenshot before clicking" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky target" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh: ax (default), full, or none" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "hover".into(),
            description: "Desktop mouse hover: move pointer over a window element or (x, y) without clicking to reveal tooltips or menus.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Element index from get_app_state or query_elements" },
                    "x": { "type": "number", "description": "X coordinate" },
                    "y": { "type": "number", "description": "Y coordinate" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space for (x, y)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID for coord_space=\"screenshot\"" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "perform_secondary_action".into(),
            description: "Desktop UI tool: invoke an accessibility action on a window element (invoke, toggle, select, expand, collapse, focus, increment, decrement).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Element index" },
                    "action": { "type": "string", "enum": ["invoke", "default_action", "toggle", "select", "expand", "collapse", "focus", "increment", "decrement"], "description": "Accessibility action name" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky target" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "scroll".into(),
            description: "Desktop mouse wheel: scroll a window element or coordinate up, down, left, or right by pages.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"], "description": "Scroll direction" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Target element index" },
                    "x": { "type": "number", "description": "X coordinate (if element target omitted)" },
                    "y": { "type": "number", "description": "Y coordinate (if element target omitted)" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space for (x, y)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID for coord_space=\"screenshot\"" },
                    "pages": { "type": "number", "exclusiveMinimum": 0, "description": "Viewport pages to scroll (> 0, default 1)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["direction"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "drag".into(),
            description: "Desktop mouse drag: drag from (from_x, from_y) to (to_x, to_y) in a window (window-local px by default; prefer move_window for exact placement).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "from_x": { "type": "number" },
                    "from_y": { "type": "number" },
                    "to_x": { "type": "number" },
                    "to_y": { "type": "number" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space for drag endpoints" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID for coord_space=\"screenshot\"" },
                    "mouse_button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left", "description": "Mouse button held during drag (default left)" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional modifier keys held during drag" },
                    "steps": { "type": "integer", "minimum": 1, "maximum": 60, "description": "Interpolation steps (default 12)" },
                    "duration_ms": { "type": "integer", "minimum": 0, "maximum": 5000, "description": "Total drag duration in ms" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["from_x", "from_y", "to_x", "to_y"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "type_text".into(),
            description: "Desktop keyboard typing: type non-empty text into a window's focused control or target element.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "text": { "type": "string", "minLength": 1, "description": "Non-empty literal text to type" },
                    "element_id": { "type": "string", "description": "Element ID to focus before typing" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Optional element index to focus before typing" },
                    "key_method": { "type": "string", "enum": ["auto", "global"], "description": "Keyboard delivery method (default auto)" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags risky input" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "press_key".into(),
            description: "Desktop keyboard shortcut: press a key or chord (e.g. Return, Escape, Ctrl+A) in the target app window (single keys use WM_KEYDOWN/WM_KEYUP in auto mode; chords/global use SendInput).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "key": { "type": "string", "description": "Key or key-combination (e.g. Return, Ctrl+A)" },
                    "key_method": { "type": "string", "enum": ["auto", "global"], "description": "Keyboard delivery method (default auto)" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky shortcut" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["key"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "set_value".into(),
            description: "Desktop app window UI value: set and verify an element's value via ValuePattern or RangeValuePattern (\"\" clears).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "description": "Element index" },
                    "value": { "type": "string", "description": "Value to assign" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky target" },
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
            description: "Move and optionally resize a window in physical screen pixels (or relative to a display work_area).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "x": { "type": "integer", "description": "Target X in physical pixels" },
                    "y": { "type": "integer", "description": "Target Y in physical pixels" },
                    "width": { "type": "integer", "minimum": 120, "description": "Optional target window width in physical pixels" },
                    "height": { "type": "integer", "minimum": 80, "description": "Optional target window height in physical pixels" },
                    "display": { "type": "string", "description": "Optional target display id (offsets x, y from that display's work_area)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "description": "Post-action state refresh (default ax)" }
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "annotate_screen".into(),
            description: "Desktop screen guide overlay: draw or clear click-through visual highlights (box, circle, arrow, badge) without stealing focus.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["draw", "clear"], "default": "draw", "description": "Whether to draw annotations or clear active overlays" },
                    "duration_ms": { "type": "integer", "minimum": 250, "maximum": 30000, "description": "Auto-fade duration in ms (default 4000)" },
                    "items": {
                        "type": "array",
                        "description": "Annotation shapes to render on-screen",
                        "items": {
                            "type": "object",
                            "properties": {
                                "app": { "type": "string" },
                                "window_id": { "type": "integer", "minimum": 1 },
                                "element_id": { "type": "string" },
                                "element_index": { "type": "integer", "minimum": 1 },
                                "shape": { "type": "string", "enum": ["box", "circle", "arrow", "badge"], "default": "box" },
                                "label": { "type": "string" },
                                "color": { "type": "string" },
                                "step": { "type": "integer", "minimum": 1 },
                                "x": { "type": "number" },
                                "y": { "type": "number" },
                                "width": { "type": "number" },
                                "height": { "type": "number" },
                                "to_x": { "type": "number" },
                                "to_y": { "type": "number" },
                                "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window" },
                                "screenshot_id": { "type": "string" }
                            },
                            "additionalProperties": false
                        }
                    }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "batch_actions".into(),
            description: "Desktop mouse and keyboard batch: run 1..=32 ordered UI steps in one app call with fail-fast errors and optional final snapshot.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Default target app name, window title, or PID" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Default target window_id" },
                    "steps": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 32,
                        "description": "Ordered list of 1..=32 UI action steps",
                        "items": {
                            "type": "object",
                            "properties": {
                                "tool": { "type": "string", "enum": ["click", "hover", "type_text", "press_key", "scroll", "drag", "perform_secondary_action", "set_value", "focus_window", "move_window", "wait"] },
                                "args": { "type": "object" },
                                "ms": { "type": "integer", "minimum": 10, "maximum": 10000, "description": "Wait duration in ms when tool=\"wait\"" }
                            },
                            "required": ["tool"],
                            "additionalProperties": false
                        }
                    },
                    "include_state_after": { "type": "boolean", "default": true, "description": "Return a single settled accessibility snapshot after the batch completes" },
                    "include_screenshot_after": { "type": "boolean", "default": false, "description": "Include screenshot in the final snapshot" }
                },
                "required": ["steps"],
                "additionalProperties": false
            }),
        },
    ]).clone()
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

fn parse_modifiers(args: &Value) -> Result<Vec<Modifier>, DesktopError> {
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

fn parse_u64_hash(args: &Value, key: &str) -> Result<Option<u64>, DesktopError> {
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
        let trimmed = s.trim().trim_start_matches("0x");
        if let Ok(n) = trimmed.parse::<u64>() {
            return Ok(Some(n));
        }
        if let Ok(n) = u64::from_str_radix(trimmed, 16) {
            return Ok(Some(n));
        }
    }
    Err(DesktopError::invalid_args(format!(
        "`{key}` must be an integer or hex hash string"
    )))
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
    action_sig: String,
    mut receipt: ActionReceipt,
    mode: ReturnStateMode,
    cfg: DesktopConfig,
    session: Arc<SessionStore>,
) -> DesktopToolResult {
    let is_verified = receipt.delivery == DeliveryStatus::DeliveredVerified;
    if session.record_action_outcome(receipt.window_id, action_sig, is_verified) {
        receipt.message.push_str(
            " [Warning: repeated identical unverified action had no observed effect — inspect state or try an alternative element/method.]",
        );
    }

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
        since_tree_hash: None,
        since_image_hash: None,
        only_if_changed: false,
        private_window_only: false,
        interactive_only: false,
    };

    if receipt.settle_after_action {
        tokio::time::sleep(Duration::from_millis(45)).await;
        let deadline = Instant::now() + Duration::from_millis(700);
        let mut saw_change = receipt.pre_action_tree_hash.is_none();
        let mut prev_hash: Option<u64> = None;
        let mut last_snap: Option<crate::model::AppSnapshot> = None;
        loop {
            let want_shot = include_screenshot && Instant::now() + Duration::from_millis(45) >= deadline;
            let p = make_params(want_shot);
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::get_app_state(&p, &s2)).await {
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
                            if let Ok(Ok(shot_snap)) = run_desktop_blocking(move || backend::get_app_state(&p2, &s3)).await {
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
            tokio::time::sleep(Duration::from_millis(45)).await;
        }
    }

    let params = make_params(include_screenshot);
    let s2 = Arc::clone(&session);
    match run_desktop_blocking(move || backend::get_app_state(&params, &s2)).await {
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
            let res = run_desktop_blocking(backend::list_displays).await;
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
            let since_image_hash = opt_str(&args, "since_image_hash");
            let only_if_changed = args
                .get("only_if_changed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let private_app = opt_str(&args, "private_app");
            let params = CaptureScreenParams {
                display,
                max_image_edge,
                image_format,
                max_image_bytes,
                region,
                since_image_hash,
                only_if_changed,
                private_app,
            };
            match run_desktop_blocking(move || backend::capture_screen(&params)).await {
                Ok(Ok(cap)) => {
                    let meta_text = serde_json::to_string_pretty(&json!({
                        "display_id": cap.display_id,
                        "unchanged": cap.unchanged,
                        "coordinate_space": "physical_screen_pixels",
                        "coordinate_note": "Bounds and screen coordinates are physical pixels on the virtual desktop (may include negative x/y), NOT logical DIPs.",
                        "bounds": cap.bounds,
                        "scale_factor": cap.scale_factor,
                        "image": cap.image_meta,
                        "displays": cap.displays,
                    }))
                    .unwrap_or_else(|_| "{}".into());
                    let mut content = vec![DesktopContent::Text(meta_text)];
                    if !cap.unchanged && !cap.screenshot_base64.is_empty() {
                        content.push(DesktopContent::Image {
                            data: cap.screenshot_base64,
                            mime_type: cap.image_meta.mime_type,
                        });
                    }
                    DesktopToolResult {
                        content,
                        is_error: false,
                        structured_content: None,
                    }
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "list_apps" => {
            let res = run_desktop_blocking(backend::list_apps).await;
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
            let res = run_desktop_blocking(move || backend::list_windows(&app, display.as_deref())).await;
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

            let since_tree_hash = match parse_u64_hash(&args, "since_tree_hash") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let since_image_hash = opt_str(&args, "since_image_hash");
            let only_if_changed = args
                .get("only_if_changed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let private_window_only = args
                .get("private_window_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let interactive_only = args
                .get("interactive_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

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
                since_tree_hash,
                since_image_hash,
                only_if_changed,
                private_window_only,
                interactive_only,
            };
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::get_app_state(&params, &s2)).await {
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
            match run_desktop_blocking(move || backend::query_elements(&params, &s2)).await {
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
                    since_tree_hash: None,
                    since_image_hash: None,
                    only_if_changed: false,
                    private_window_only: false,
                    interactive_only: false,
                };
                let s2 = Arc::clone(&session);
                let snap = match run_desktop_blocking(move || backend::get_app_state(&params, &s2)).await {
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
                tokio::time::sleep(Duration::from_millis(45)).await;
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
            let modifiers = match parse_modifiers(&args) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let verify_patch = args.get("verify_patch").and_then(|v| v.as_bool());
            let sig = format!(
                "click:{}:{:?}:{:?}:{:?}:{:?}:{}",
                app,
                element_id,
                element_index,
                x.map(|v| v.round() as i64),
                y.map(|v| v.round() as i64),
                mouse_button
            );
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
                modifiers,
                confirm,
                verify_patch,
            };
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::click(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "hover" => {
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
            if element_index.is_none() && element_id.is_none() && (x.is_none() || y.is_none()) {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide `element_id`/`element_index` or both `x` and `y`",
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
            let sig = format!(
                "hover:{}:{:?}:{:?}:{:?}:{:?}",
                app,
                element_id,
                element_index,
                x.map(|v| v.round() as i64),
                y.map(|v| v.round() as i64),
            );
            let params = HoverParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                x,
                y,
                coord_space,
                screenshot_id,
                dwell_ms: args.get("dwell_ms").and_then(|v| v.as_u64()).unwrap_or(0),
                hover_method: opt_str(&args, "hover_method").unwrap_or_else(|| "auto".into()),
            };
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::hover(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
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
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let sig = format!(
                "sec:{}:{}:{:?}:{}",
                app, action, element_id, element_index
            );
            let params = SecondaryActionParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                action,
                confirm,
            };
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || {
                backend::perform_secondary_action(&params, &cfg2, &s2)
            })
            .await
            {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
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
            let sig = format!(
                "scroll:{}:{}:{:?}:{:?}",
                app, direction, element_index, pages
            );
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
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::scroll(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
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
            let mouse_button = opt_str(&args, "mouse_button")
                .unwrap_or_else(|| "left".into())
                .to_ascii_lowercase();
            if !matches!(mouse_button.as_str(), "left" | "right" | "middle") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`mouse_button` must be `left`, `right`, or `middle` (got `{mouse_button}`)"
                )));
            }
            let modifiers = match parse_modifiers(&args) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let steps = args
                .get("steps")
                .and_then(|v| v.as_u64())
                .map(|s| s.clamp(1, 60) as u32)
                .unwrap_or(12);
            let duration_ms = args
                .get("duration_ms")
                .and_then(|v| v.as_u64())
                .map(|d| d.min(5000))
                .unwrap_or((steps as u64) * 15);
            let sig = format!(
                "drag:{}:{}:{}:{}:{}:{}",
                app,
                from_x.round() as i64,
                from_y.round() as i64,
                to_x.round() as i64,
                to_y.round() as i64,
                mouse_button
            );
            let params = DragParams {
                app: app.clone(),
                window_id,
                from_x,
                from_y,
                to_x,
                to_y,
                coord_space,
                screenshot_id,
                mouse_button,
                modifiers,
                steps,
                duration_ms,
                confirm: false,
            };
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::drag(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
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
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sig = format!("type:{}:{}:{:?}", app, text, element_index);
            let params = TypeTextParams {
                app: app.clone(),
                window_id,
                text,
                element_index,
                element_id,
                key_method,
                confirm,
            };
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::type_text(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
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
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sig = format!("key:{}:{}", app, key);
            let params = PressKeyParams {
                app: app.clone(),
                window_id,
                key,
                key_method,
                confirm,
            };
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::press_key(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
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
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sig = format!("setval:{}:{}:{}", app, element_index, value);
            let params = SetValueParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                value,
                confirm,
            };
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::set_value(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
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
            let sig = format!("focus:{}:{:?}", app, window_id);
            let params = FocusWindowParams { app: app.clone(), window_id };
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::focus_window(&params, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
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
            let sig = format!("move:{}:{}:{}", app, x, y);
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
            match run_desktop_blocking(move || backend::move_window(&params, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "annotate_screen" => {
            let action_str = opt_str(&args, "action").unwrap_or_else(|| "draw".into());
            let action = match action_str.to_ascii_lowercase().as_str() {
                "draw" => AnnotateAction::Draw,
                "clear" => AnnotateAction::Clear,
                other => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                        "`action` must be `draw` or `clear` (got `{other}`)"
                    )));
                }
            };
            let duration_ms = args
                .get("duration_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(4000)
                .clamp(250, 30_000);
            let mut items = Vec::new();
            if action == AnnotateAction::Draw {
                let raw_items = args
                    .get("items")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| {
                        DesktopError::invalid_args("`items` array is required when action is `draw`")
                    });
                let arr = match raw_items {
                    Ok(a) if !a.is_empty() => a,
                    Ok(_) => {
                        return DesktopToolResult::from_error(&DesktopError::invalid_args(
                            "`items` must not be empty when action is `draw`",
                        ));
                    }
                    Err(e) => return DesktopToolResult::from_error(&e),
                };
                for it in arr {
                    let cs = match CoordSpace::parse(opt_str(it, "coord_space").as_deref()) {
                        Ok(c) => c,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    items.push(AnnotationItem {
                        app: opt_str(it, "app"),
                        window_id: opt_i64(it, "window_id").ok().flatten(),
                        element_index: opt_usize(it, "element_index").ok().flatten(),
                        element_id: opt_str(it, "element_id"),
                        shape: AnnotationShape::parse(opt_str(it, "shape").as_deref()),
                        label: opt_str(it, "label"),
                        color: opt_str(it, "color"),
                        step: it.get("step").and_then(|v| v.as_u64()).map(|n| n as u32),
                        x: opt_f64(it, "x").ok().flatten(),
                        y: opt_f64(it, "y").ok().flatten(),
                        width: opt_f64(it, "width").ok().flatten(),
                        height: opt_f64(it, "height").ok().flatten(),
                        to_x: opt_f64(it, "to_x").ok().flatten(),
                        to_y: opt_f64(it, "to_y").ok().flatten(),
                        coord_space: cs,
                        screenshot_id: opt_str(it, "screenshot_id"),
                    });
                }
            }
            let params = AnnotateParams {
                action,
                items,
                duration_ms,
            };
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::annotate_screen(&params, &s2)).await {
                Ok(Ok(msg)) => DesktopToolResult {
                    content: vec![DesktopContent::Text(msg)],
                    is_error: false,
                    structured_content: None,
                },
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "batch_actions" => {
            let default_app = opt_str(&args, "app");
            let default_wid = opt_i64(&args, "window_id").ok().flatten();
            let include_state_after = args
                .get("include_state_after")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let include_screenshot_after = args
                .get("include_screenshot_after")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let Some(steps) = args.get("steps").and_then(|v| v.as_array()) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required `steps` array",
                ));
            };
            if steps.is_empty() || steps.len() > 32 {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`steps` must contain 1..=32 entries (got {})",
                    steps.len()
                )));
            }
            const ALLOWED: &[&str] = &[
                "click",
                "hover",
                "type_text",
                "press_key",
                "scroll",
                "drag",
                "perform_secondary_action",
                "set_value",
                "focus_window",
                "move_window",
                "wait",
            ];
            for (idx, step) in steps.iter().enumerate() {
                let tool = step.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                if !ALLOWED.contains(&tool) {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                        "Step {}: unsupported batch tool `{tool}`",
                        idx + 1
                    )));
                }
                if tool != "wait" {
                    let step_args = step.get("args").and_then(|v| v.as_object());
                    if step_args.is_none() {
                        return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                            "Step {} (`{tool}`) requires an `args` object",
                            idx + 1
                        )));
                    }
                }
            }

            #[cfg(target_os = "windows")]
            let mut monitor = backend::windows::ScopedInputMonitor::start();
            let mut completed_steps = 0usize;
            let mut last_app = default_app.clone().unwrap_or_default();
            let mut last_wid = default_wid;

            for (idx, step) in steps.iter().enumerate() {
                #[cfg(target_os = "windows")]
                if let Some(m) = monitor.as_mut() {
                    if let Err(e) = m.check_user_takeover() {
                        return DesktopToolResult {
                            content: vec![DesktopContent::Text(format!(
                                "Batch aborted at step {} (completed_steps={completed_steps}): {}",
                                idx + 1,
                                e.message
                            ))],
                            is_error: true,
                            structured_content: Some(json!({
                                "code": format!("{:?}", e.code),
                                "completed_steps": completed_steps,
                                "failed_step": idx + 1,
                            })),
                        };
                    }
                }
                let tool = step.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                if tool == "wait" {
                    let ms = step
                        .get("ms")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(200)
                        .clamp(10, 10_000);
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    completed_steps += 1;
                    continue;
                }
                let mut step_args = step
                    .get("args")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if let Some(obj) = step_args.as_object_mut() {
                    if !obj.contains_key("app") {
                        if let Some(ref a) = default_app {
                            obj.insert("app".into(), json!(a));
                        }
                    }
                    if !obj.contains_key("window_id") {
                        if let Some(w) = default_wid {
                            obj.insert("window_id".into(), json!(w));
                        }
                    }
                    obj.insert("return_state".into(), json!("none"));
                    if let Some(a) = obj.get("app").and_then(|v| v.as_str()) {
                        last_app = a.to_string();
                    }
                    if let Some(w) = obj.get("window_id").and_then(|v| v.as_i64()) {
                        last_wid = Some(w);
                    }
                }
                let mut step_cfg = cfg.clone();
                step_cfg.skip_post_sleep = true;
                let res = Box::pin(execute_tool(
                    tool,
                    step_args,
                    step_cfg,
                    Arc::clone(&session),
                ))
                .await;
                if res.is_error {
                    let msg = res
                        .content
                        .iter()
                        .filter_map(|c| match c {
                            DesktopContent::Text(t) => Some(t.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    return DesktopToolResult {
                        content: vec![DesktopContent::Text(format!(
                            "Batch failed at step {} (`{tool}`, completed_steps={completed_steps}): {msg}",
                            idx + 1
                        ))],
                        is_error: true,
                        structured_content: Some(json!({
                            "completed_steps": completed_steps,
                            "failed_step": idx + 1,
                            "failed_tool": tool,
                        })),
                    };
                }
                if let Some(sc) = res.structured_content.as_ref() {
                    if let Some(wid) = sc.get("window_id").and_then(|v| v.as_i64()) {
                        if wid > 0 {
                            last_wid = Some(wid);
                        }
                    }
                }
                completed_steps += 1;
            }
            #[cfg(target_os = "windows")]
            drop(monitor);

            if !include_state_after || (last_app.is_empty() && last_wid.is_none()) {
                return DesktopToolResult {
                    content: vec![DesktopContent::Text(format!(
                        "Completed {completed_steps} batch step(s)."
                    ))],
                    is_error: false,
                    structured_content: Some(json!({
                        "completed_steps": completed_steps,
                        "window_id": last_wid,
                    })),
                };
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            let state_params = GetStateParams {
                app: last_app,
                window_id: last_wid,
                include_ax: true,
                include_screenshot: include_screenshot_after,
                text_limit: TextLimit::Default500,
                max_tree_nodes: 1200,
                max_tree_depth: 64,
                max_image_edge: cfg.default_max_image_edge,
                image_format: ImageFormat::Jpeg,
                max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
                region: None,
                since_tree_hash: None,
                since_image_hash: None,
                only_if_changed: false,
                private_window_only: false,
                interactive_only: false,
            };
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::get_app_state(&state_params, &s2)).await {
                Ok(Ok(snap)) => {
                    let mut out = snapshot_to_result(snap, None);
                    if let Some(DesktopContent::Text(ref mut t)) = out.content.first_mut() {
                        *t = format!("Completed {completed_steps} batch step(s).\n\n{t}");
                    }
                    out
                }
                Ok(Err(e)) => DesktopToolResult {
                    content: vec![DesktopContent::Text(format!(
                        "Completed {completed_steps} batch step(s) (post-batch state unavailable: {}).",
                        e.message
                    ))],
                    is_error: false,
                    structured_content: Some(json!({
                        "completed_steps": completed_steps,
                        "window_id": last_wid,
                    })),
                },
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
    fn all_19_tools_have_strict_object_schemas_and_global_default_on() {
        let defs = all_tool_definitions();
        assert_eq!(defs.len(), 19);
        for d in defs {
            assert_eq!(d.input_schema["type"], "object");
            assert_eq!(d.input_schema["additionalProperties"], false);
            assert!(!d.description.trim().is_empty());
        }
        let os_defs = tool_definitions();
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        assert_eq!(os_defs.len(), 19);

        let default_cfg = DesktopConfig::from_env_map(&std::collections::BTreeMap::new());
        assert!(default_cfg.allow_global_input);
        assert!(!default_cfg.safety_gate);
        let mut disabled_map = std::collections::BTreeMap::new();
        disabled_map.insert("WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT".into(), "0".into());
        disabled_map.insert("WAYSTONE_DESKTOP_SAFETY_GATE".into(), "1".into());
        let disabled_cfg = DesktopConfig::from_env_map(&disabled_map);
        assert!(!disabled_cfg.allow_global_input);
        assert!(disabled_cfg.safety_gate);
    }

    #[tokio::test]
    async fn batch_actions_validation_and_annotate_clear_work() {
        let svc_session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();

        let empty_batch = execute_tool(
            "batch_actions",
            json!({"app": "Notepad", "steps": []}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(empty_batch.is_error);
        assert_eq!(empty_batch.structured_content.unwrap()["code"], "INVALID_ARGS");

        let bad_tool = execute_tool(
            "batch_actions",
            json!({"app": "Notepad", "steps": [{"tool": "capture_screen", "args": {}}]}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(bad_tool.is_error);
        assert_eq!(bad_tool.structured_content.unwrap()["code"], "INVALID_ARGS");

        let wait_only = execute_tool(
            "batch_actions",
            json!({"steps": [{"tool": "wait", "ms": 15}], "include_state_after": false}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(!wait_only.is_error);
        assert_eq!(wait_only.structured_content.unwrap()["completed_steps"], 1);

        let clear_res = execute_tool(
            "annotate_screen",
            json!({"action": "clear"}),
            cfg,
            svc_session,
        )
        .await;
        assert!(!clear_res.is_error);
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

    #[tokio::test]
    async fn get_app_state_exposes_interactive_only_and_worker_reuses_thread() {
        let defs = all_tool_definitions();
        let get_state = defs.iter().find(|d| d.name == "get_app_state").unwrap();
        assert!(get_state.input_schema["properties"].get("interactive_only").is_some());

        let t1 = run_desktop_blocking(|| std::thread::current().id()).await.unwrap();
        let t2 = run_desktop_blocking(|| std::thread::current().id()).await.unwrap();
        assert_eq!(t1, t2);
    }
}
