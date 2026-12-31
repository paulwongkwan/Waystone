use serde_json::json;
use std::sync::OnceLock;
use crate::model::DesktopToolDef;

static ALL_TOOLS: OnceLock<Vec<DesktopToolDef>> = OnceLock::new();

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
                    "max_image_edge": { "type": "integer", "minimum": 256, "maximum": 4096, "description": "Max screenshot long edge in pixels (default 1280)" },
                    "image_format": { "type": "string", "enum": ["jpeg", "png"], "default": "jpeg", "description": "Screenshot encoding format (default jpeg)" },
                    "max_image_bytes": { "type": "integer", "minimum": 16384, "maximum": 2000000, "description": "Adaptive raw image byte budget (default 110000)" },
                    "since_image_hash": { "type": "string", "description": "Previous image_hash to check for visual changes" },
                    "only_if_changed": { "type": "boolean", "default": false, "description": "Return unchanged: true when since_image_hash matches" },
                    "private_app": { "type": "string", "description": "Optional app name/title/PID to isolate (compositing only that app's windows onto black)" },
                    "region": {
                        "type": "object",
                        "description": "Optional crop rectangle (physical px relative to captured origin by default, or set coord_space=\"normalized\" for 0..=1000 / \"screenshot\" with screenshot_id)",
                        "properties": {
                            "x": { "type": "number", "description": "Region left X coordinate" },
                            "y": { "type": "number", "description": "Region top Y coordinate" },
                            "width": { "type": "number", "exclusiveMinimum": 0, "description": "Region width (> 0)" },
                            "height": { "type": "number", "exclusiveMinimum": 0, "description": "Region height (> 0)" },
                            "coord_space": { "type": "string", "enum": ["window", "screen", "screenshot", "normalized"], "description": "Coordinate space for the region rectangle" },
                            "screenshot_id": { "type": "string", "description": "Cached screenshot ID when coord_space=\"screenshot\"" }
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Specific window_id from list_windows" },
                    "include_ax": { "type": "boolean", "default": true, "description": "Include accessibility tree, focus, and selection" },
                    "include_screenshot": { "type": "boolean", "default": false, "description": "Capture and return a resized screenshot (default false)" },
                    "interactive_only": { "type": "boolean", "default": false, "description": "Omit non-interactive static/container nodes to save tokens" },
                    "text_limit": {
                        "anyOf": [
                            { "type": "integer", "minimum": 1 },
                            { "type": "string", "enum": ["max"] }
                        ],
                        "description": "Max characters per element text/value (default 500 or \"max\"). Note: TreeHash hashes the rendered tree at the requested text_limit/interactive_only settings."
                    },
                    "max_tree_nodes": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Max accessibility nodes (default 1200)" },
                    "max_tree_depth": { "type": "integer", "minimum": 1, "maximum": 256, "description": "Max accessibility tree depth (default 64)" },
                    "max_image_edge": { "type": "integer", "minimum": 256, "maximum": 4096, "description": "Max screenshot long edge in pixels (default 1280)" },
                    "image_format": { "type": "string", "enum": ["jpeg", "png"], "default": "jpeg", "description": "Screenshot format (default jpeg)" },
                    "max_image_bytes": { "type": "integer", "minimum": 16384, "maximum": 2000000, "description": "Adaptive raw image byte budget (default 110000)" },
                    "since_tree_hash": {
                        "anyOf": [
                            { "type": "integer" },
                            { "type": "string" }
                        ],
                        "description": "Previous tree_hash for delta/unchanged checks (must be generated with matching text_limit/interactive_only settings)"
                    },
                    "since_image_hash": { "type": "string", "description": "Previous image_hash for delta/unchanged checks" },
                    "only_if_changed": { "type": "boolean", "default": false, "description": "Return unchanged: true when hashes match" },
                    "private_window_only": { "type": "boolean", "default": false, "description": "Capture only the target window surface without occluding windows" },
                    "include_ocr": { "type": "boolean", "default": false, "description": "Run native OS / OCR fallback to emit OcrText elements" },
                    "diff_crop": { "type": "boolean", "default": false, "description": "When since_image_hash is provided and changes exist, crop screenshot to the changed bounding box" },
                    "som_overlay": { "type": "boolean", "default": false, "description": "Burn numbered Set-of-Mark index badges ([1], [2], ...) for interactive/OCR elements onto the returned screenshot" },
                    "diff_only": { "type": "boolean", "default": false, "description": "Return only added/removed/changed accessibility elements since since_tree_hash (or last cached snapshot) to save tokens" },
                    "region": {
                        "type": "object",
                        "description": "Optional crop rectangle (window-local px by default, or set coord_space=\"normalized\" for 0..=1000 / \"screenshot\" with screenshot_id for 2-step zoom)",
                        "properties": {
                            "x": { "type": "number", "description": "Region left X coordinate" },
                            "y": { "type": "number", "description": "Region top Y coordinate" },
                            "width": { "type": "number", "exclusiveMinimum": 0, "description": "Region width (> 0)" },
                            "height": { "type": "number", "exclusiveMinimum": 0, "description": "Region height (> 0)" },
                            "coord_space": { "type": "string", "enum": ["window", "screen", "screenshot", "normalized"], "description": "Coordinate space for the region rectangle" },
                            "screenshot_id": { "type": "string", "description": "Cached screenshot ID when coord_space=\"screenshot\"" }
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id" },
                    "wait_for_text": { "type": "string", "description": "Substring to wait for in the accessibility tree" },
                    "wait_for_role": { "type": "string", "description": "Role name to wait for" },
                    "wait_for_visual_change": { "type": "boolean", "default": false, "description": "Wait until the window screenshot visually changes" },
                    "absent": { "type": "boolean", "default": false, "description": "Wait until matching text/role disappears" },
                    "settle_ms": { "type": "integer", "minimum": 50, "maximum": 5000, "description": "Steady-tree settle window in ms (default 150)" },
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Specific window_id from list_windows" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Element index from get_app_state or query_elements" },
                    "ocr_text": { "type": "string", "description": "Visible text phrase to locate via OCR/AX and click its center (ideal for canvas/GPU apps)" },
                    "x": { "type": "number", "description": "X coordinate" },
                    "y": { "type": "number", "description": "Y coordinate" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space: window (default), normalized (0..=1000), screenshot, or screen (physical desktop px)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID from get_app_state (required for region-cropped screenshot coords)" },
                    "click_count": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Number of clicks (default 1)" },
                    "mouse_button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button (default left)" },
                    "click_method": { "type": "string", "enum": ["auto", "accessibility", "app_post", "global"], "description": "Click delivery method (default auto)" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional modifier keys held during click" },
                    "verify_patch": { "type": "boolean", "description": "Verify 16x16 visual patch matches cached screenshot before clicking (coordinate clicks only; requires a valid cached screenshot_id)" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky target" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Element index from get_app_state or query_elements" },
                    "ocr_text": { "type": "string", "description": "Visible text phrase to locate via OCR/AX and click its center (ideal for canvas/GPU apps)" },
                    "x": { "type": "number", "description": "X coordinate" },
                    "y": { "type": "number", "description": "Y coordinate" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space for (x, y)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID for coord_space=\"screenshot\"" },
                    "dwell_ms": { "type": "integer", "minimum": 0, "maximum": 5000, "description": "Optional hover dwell time in ms" },
                    "hover_method": { "type": "string", "enum": ["auto", "app_post", "global"], "description": "Hover delivery method (default auto)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Element index" },
                    "action": { "type": "string", "enum": ["invoke", "default_action", "toggle", "select", "expand", "collapse", "focus", "scroll_into_view", "increment", "decrement"], "description": "Accessibility action name" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky target" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"], "description": "Scroll direction" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Target element index" },
                    "x": { "type": "number", "description": "X coordinate (if element target omitted)" },
                    "y": { "type": "number", "description": "Y coordinate (if element target omitted)" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space for (x, y)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID for coord_space=\"screenshot\"" },
                    "pages": { "type": "number", "minimum": 0.05, "maximum": 50, "description": "Viewport pages to scroll (0.05..=50, default 1)" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
                },
                "required": ["direction"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "drag".into(),
            description: "Desktop mouse drag: drag between elements (from_element_id/index -> to_element_id/index) or coordinates (from_x, from_y -> to_x, to_y).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "from_element_id": { "type": "string", "description": "Source element ID from get_app_state or query_elements" },
                    "from_element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Source element index" },
                    "to_element_id": { "type": "string", "description": "Destination element ID from get_app_state or query_elements" },
                    "to_element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Destination element index" },
                    "from_x": { "type": "number", "description": "Drag start X coordinate" },
                    "from_y": { "type": "number", "description": "Drag start Y coordinate" },
                    "to_x": { "type": "number", "description": "Drag destination X coordinate" },
                    "to_y": { "type": "number", "description": "Drag destination Y coordinate" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space for drag endpoints" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID for coord_space=\"screenshot\"" },
                    "mouse_button": { "type": "string", "enum": ["left", "right", "middle"], "default": "left", "description": "Mouse button held during drag (default left)" },
                    "modifiers": { "type": "array", "items": { "type": "string" }, "description": "Optional modifier keys held during drag" },
                    "steps": { "type": "integer", "minimum": 1, "maximum": 60, "description": "Interpolation steps (default 12)" },
                    "duration_ms": { "type": "integer", "minimum": 0, "maximum": 5000, "description": "Total drag duration in ms" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky drag" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "type_text".into(),
            description: "Desktop keyboard typing: type or paste non-empty text into a window's focused control or target element, with optional clear_first and submit.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "text": { "type": "string", "minLength": 1, "description": "Non-empty literal text to type" },
                    "element_id": { "type": "string", "description": "Element ID to focus before typing" },
                    "element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Optional element index to focus before typing" },
                    "key_method": { "type": "string", "enum": ["auto", "global"], "description": "Keyboard delivery method (default auto)" },
                    "input_mode": { "type": "string", "enum": ["auto", "keys", "paste"], "default": "auto", "description": "Text entry mode: auto/keys (keystrokes) or paste (fast clipboard paste with automatic clipboard restore)" },
                    "clear_first": { "type": "boolean", "default": false, "description": "Select-all and clear the target field before typing" },
                    "submit": { "type": "boolean", "default": false, "description": "Press Return/Enter immediately after typing" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags risky input" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "key": { "type": "string", "description": "Key or key-combination (e.g. Return, Ctrl+A)" },
                    "key_method": { "type": "string", "enum": ["auto", "global"], "description": "Keyboard delivery method (default auto)" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky shortcut" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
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
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements" },
                    "element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Element index" },
                    "value": { "type": "string", "description": "Value to assign" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation when safety gate flags a risky target" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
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
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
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
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "annotate_screen".into(),
            description: "Desktop screen guide overlay: draw or clear click-through visual highlights (box, circle, arrow, badge) without stealing focus.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Optional default app name, executable, window title, or PID inherited by items that omit `app`" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional default window_id inherited by items that omit `window_id`" },
                    "action": { "type": "string", "enum": ["draw", "clear"], "default": "draw", "description": "Whether to draw annotations or clear active overlays" },
                    "duration_ms": { "type": "integer", "minimum": 250, "maximum": 30000, "description": "Auto-fade duration in ms (default 4000)" },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "description": "Annotation shapes to render on-screen (1..=64)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "app": { "type": "string", "description": "Target app name, executable, title, or PID for this item" },
                                "window_id": { "type": "integer", "minimum": 1, "description": "Target window_id for this item" },
                                "element_id": { "type": "string", "description": "Element ID from get_app_state or query_elements to highlight" },
                                "element_index": { "type": "integer", "minimum": 1, "maximum": 10000, "description": "Element index to highlight" },
                                "shape": { "type": "string", "enum": ["box", "circle", "arrow", "badge"], "default": "box", "description": "Annotation shape to draw" },
                                "label": { "type": "string", "description": "Optional text label displayed alongside the annotation" },
                                "color": { "type": "string", "description": "Highlight color (hex like #22c55e or named color)" },
                                "step": { "type": "integer", "minimum": 1, "maximum": 999, "description": "Optional numeric step badge" },
                                "x": { "type": "number", "description": "Anchor X coordinate" },
                                "y": { "type": "number", "description": "Anchor Y coordinate" },
                                "width": { "type": "number", "description": "Box/circle width" },
                                "height": { "type": "number", "description": "Box/circle height" },
                                "to_x": { "type": "number", "description": "Arrow endpoint X coordinate" },
                                "to_y": { "type": "number", "description": "Arrow endpoint Y coordinate" },
                                "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "window", "description": "Coordinate space for this annotation item" },
                                "screenshot_id": { "type": "string", "description": "Cached screenshot ID when coord_space=\"screenshot\"" }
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
                    "app": { "type": "string", "description": "Default target app name, executable, window title, or PID" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Default target window_id" },
                    "steps": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 32,
                        "description": "Ordered list of 1..=32 UI action steps",
                        "items": {
                            "type": "object",
                            "properties": {
                                "tool": { "type": "string", "enum": ["click", "hover", "type_text", "press_key", "scroll", "drag", "perform_secondary_action", "set_value", "focus_window", "move_window", "wait", "wait_for_state"], "description": "Desktop Pilot tool name to execute for this step" },
                                "args": { "type": "object", "description": "Tool arguments object matching the chosen step tool's schema" },
                                "ms": { "type": "integer", "minimum": 10, "maximum": 10000, "description": "Wait duration in ms when tool=\"wait\"" },
                                "optional": { "type": "boolean", "default": false, "description": "If true, log and skip step failure instead of aborting the batch" }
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
        DesktopToolDef {
            name: "clipboard".into(),
            description: "Read, write, or clear the OS clipboard (secrets are redacted on read when SafetyMode is active; 256 KiB cap).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["read", "write", "clear"], "description": "Clipboard operation" },
                    "text": { "type": "string", "description": "Text to write when action=\"write\"" }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "manage_window".into(),
            description: "Minimize, maximize, restore, close, snap, or center a target window.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "App name, executable, window title, or PID (optional when `window_id` is provided)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "action": { "type": "string", "enum": ["minimize", "maximize", "restore", "close", "snap_left", "snap_right", "center"], "description": "Window management action" },
                    "confirm": { "type": "boolean", "default": false, "description": "Explicit confirmation required for action=\"close\"" },
                    "return_state": { "type": "string", "enum": ["ax", "full", "none"], "default": "none", "description": "Post-action state refresh: none (default, lean receipt), ax (accessibility tree), or full (tree + screenshot)" }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "get_action_log".into(),
            description: "Return recent gateway audit activity (matching Overview -> Recent Gateway Activity) plus in-process Desktop Pilot action trace entries (up to 200 most recent).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max entries to return (default 50)" },
                    "plugin": { "type": "string", "description": "Optional plugin ID filter (e.g. \"desktop-pilot\"); omit for all recent gateway activity" }
                },
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "reset_kill_switch".into(),
            description: "Reset the Desktop Pilot double-Esc kill switch latch after user interruption.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "element_at_point".into(),
            description: "Hit-test a screen or window coordinate in O(1) to inspect the live UI element underneath and detect whether another window occludes the target.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Optional app name, executable, window title, or PID (needed for window/normalized/screenshot coordinates and occlusion checks)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id from list_windows" },
                    "x": { "type": "number", "description": "X coordinate" },
                    "y": { "type": "number", "description": "Y coordinate" },
                    "coord_space": { "type": "string", "enum": ["window", "screenshot", "screen", "normalized"], "default": "screen", "description": "Coordinate space (default screen physical px; window/normalized/screenshot when app/window_id provided)" },
                    "screenshot_id": { "type": "string", "description": "Screenshot ID for coord_space=\"screenshot\" or zoomed \"normalized\"" }
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }),
        },
        DesktopToolDef {
            name: "get_focused_element".into(),
            description: "Inspect the currently keyboard-focused UI control, text selection, and caret rectangle in O(1) without walking the full accessibility tree.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Optional app filter (omit to inspect whichever window currently has keyboard focus)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window_id filter" }
                },
                "additionalProperties": false
            }),
        },
    ]).clone()
}

