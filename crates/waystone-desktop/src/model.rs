use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::time::Instant;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn center(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn is_non_empty(self) -> bool {
        self.width > 0.0 && self.height > 0.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub pid: u32,
    pub executable: String,
    pub window_count: usize,
    pub is_foreground: bool,
    pub is_taskbar: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub bounds: Option<Rect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    pub index: usize,
    pub is_primary: bool,
    pub bounds: Rect,
    pub work_area: Rect,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub scale_factor: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayLayout {
    pub virtual_bounds: Rect,
    pub displays: Vec<DisplayInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    pub window_id: i64,
    pub pid: u32,
    pub title: String,
    pub class_name: String,
    pub bounds: Rect,
    pub is_focused: bool,
    pub is_minimized: bool,
    pub is_maximized: bool,
    pub is_popup: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub display_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub scale_factor: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElementRecord {
    pub index: usize,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub element_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub runtime_id: Vec<i32>,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub automation_id: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub name_digest: String,
    pub role: String,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub class_name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub value: Option<String>,
    pub is_enabled: bool,
    pub is_focused: bool,
    pub is_password: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub toggle_state: Option<String>,
    pub native_hwnd: i64,
    pub window_hwnd: i64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub bounds: Option<Rect>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub actions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageMeta {
    pub width: u32,
    pub height: u32,
    pub scale_x: f64,
    pub scale_y: f64,
    #[serde(default)]
    pub offset_x: f64,
    #[serde(default)]
    pub offset_y: f64,
    #[serde(default)]
    pub raw_bytes: usize,
    #[serde(default)]
    pub budget_scaled: bool,
    #[serde(default)]
    pub max_image_bytes: usize,
    #[serde(default)]
    pub screenshot_id: String,
    #[serde(default)]
    pub is_region: bool,
    pub mime_type: String,
}

#[derive(Debug, Clone)]
pub struct AppSnapshot {
    pub app_name: String,
    pub pid: u32,
    pub window: WindowInfo,
    pub focused_summary: Option<String>,
    pub selected_text: Option<String>,
    pub tree_text: String,
    pub elements: Vec<ElementRecord>,
    pub image_meta: Option<ImageMeta>,
    pub screenshot_base64: Option<String>,
    pub ax_included: bool,
    pub tree_hash: u64,
    pub truncated: bool,
    pub truncated_by_nodes: bool,
    pub truncated_by_depth: bool,
    pub visited_nodes: usize,
    pub note: Option<String>,
    pub captured_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoordSpace {
    #[default]
    Window,
    Screenshot,
    Screen,
}

impl CoordSpace {
    pub fn parse(raw: Option<&str>) -> Result<Self, DesktopError> {
        let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(Self::Window);
        };
        match s.to_ascii_lowercase().as_str() {
            "window" => Ok(Self::Window),
            "screenshot" => Ok(Self::Screenshot),
            "screen" => Ok(Self::Screen),
            other => Err(DesktopError::invalid_args(format!(
                "Invalid coord_space `{other}` (expected `window`, `screenshot`, or `screen`)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextLimit {
    Chars(usize),
    #[default]
    Default500,
    Max,
}

impl TextLimit {
    pub fn as_opt_usize(self) -> Option<usize> {
        match self {
            Self::Chars(n) => Some(n),
            Self::Default500 => Some(500),
            Self::Max => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReturnStateMode {
    #[default]
    Ax,
    Full,
    None,
}

impl ReturnStateMode {
    pub fn parse(raw: Option<&str>, default: Self) -> Result<Self, DesktopError> {
        let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(default);
        };
        match s.to_ascii_lowercase().as_str() {
            "ax" => Ok(Self::Ax),
            "full" => Ok(Self::Full),
            "none" => Ok(Self::None),
            other => Err(DesktopError::invalid_args(format!(
                "Invalid return_state `{other}` (expected `ax`, `full`, or `none`)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    DeliveredVerified,
    DeliveredUnverified,
    NotDelivered,
    Uncertain,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidArgs,
    InvalidIndex,
    NotSupported,
    AppNotFound,
    PermDenied,
    Stale,
    ObservationExpired,
    StateUnavailable,
    AppUnresponsive,
    Disabled,
    ActionFailed,
}

#[derive(Debug, Clone)]
pub struct DesktopError {
    pub code: ErrorCode,
    pub delivery: DeliveryStatus,
    pub message: String,
}

impl DesktopError {
    pub fn new(code: ErrorCode, delivery: DeliveryStatus, message: impl Into<String>) -> Self {
        Self {
            code,
            delivery,
            message: message.into(),
        }
    }

    pub fn invalid_args(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidArgs, DeliveryStatus::NotDelivered, msg)
    }

    pub fn invalid_index(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidIndex, DeliveryStatus::NotDelivered, msg)
    }

    pub fn observation_expired(msg: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::ObservationExpired,
            DeliveryStatus::NotDelivered,
            msg,
        )
    }

    pub fn not_supported(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotSupported, DeliveryStatus::NotDelivered, msg)
    }

    pub fn app_not_found(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::AppNotFound, DeliveryStatus::NotDelivered, msg)
    }

    pub fn perm_denied(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::PermDenied, DeliveryStatus::NotDelivered, msg)
    }

    pub fn stale(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Stale, DeliveryStatus::NotDelivered, msg)
    }

    pub fn state_unavailable(msg: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::StateUnavailable,
            DeliveryStatus::NotDelivered,
            msg,
        )
    }

    pub fn app_unresponsive(msg: impl Into<String>) -> Self {
        Self::new(
            ErrorCode::AppUnresponsive,
            DeliveryStatus::NotDelivered,
            msg,
        )
    }

    pub fn disabled(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Disabled, DeliveryStatus::NotDelivered, msg)
    }

    pub fn uncertain(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ActionFailed, DeliveryStatus::Uncertain, msg)
    }

    pub fn action_failed(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ActionFailed, DeliveryStatus::NotDelivered, msg)
    }
}

impl fmt::Display for DesktopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{:?}] {}", self.code, self.message)
    }
}

impl std::error::Error for DesktopError {}

#[derive(Debug, Clone)]
pub struct ActionReceipt {
    pub delivery: DeliveryStatus,
    pub via: String,
    pub message: String,
    pub window_id: i64,
    pub pre_action_tree_hash: Option<u64>,
    pub allow_hash_verification: bool,
    pub settle_after_action: bool,
}

#[derive(Debug, Clone)]
pub struct DesktopToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone)]
pub enum DesktopContent {
    Text(String),
    Image { data: String, mime_type: String },
}

#[derive(Debug, Clone)]
pub struct DesktopToolResult {
    pub content: Vec<DesktopContent>,
    pub is_error: bool,
    pub structured_content: Option<Value>,
}

impl DesktopToolResult {
    pub fn ok_text(text: impl Into<String>) -> Self {
        Self {
            content: vec![DesktopContent::Text(text.into())],
            is_error: false,
            structured_content: None,
        }
    }

    pub fn from_error(err: &DesktopError) -> Self {
        Self {
            content: vec![DesktopContent::Text(err.to_string())],
            is_error: true,
            structured_content: Some(serde_json::json!({
                "code": err.code,
                "delivery": err.delivery,
                "error": err.message,
            })),
        }
    }
}

/// UTF-8 safe character truncation ending with `...` when truncated.
pub fn limit_text(s: &str, limit: TextLimit) -> String {
    let Some(max_chars) = limit.as_opt_usize() else {
        return s.to_string();
    };
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

/// Masks sensitive password values before rendering or caching.
pub fn redact_if_password(value: &str, is_password: bool) -> String {
    if is_password {
        "[REDACTED]".to_string()
    } else {
        value.to_string()
    }
}

/// Short 8-hex-char SHA-256 digest of an element name for stable re-identification.
pub fn name_digest(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    let mut hasher = Sha256::new();
    hasher.update(name.as_bytes());
    let digest = hasher.finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

/// Stable logical element identifier that survives layout shifts and UIA runtime_id
/// regeneration across observations.
pub fn compute_logical_element_id(
    role: &str,
    automation_id: &str,
    digest: &str,
    occurrence: usize,
) -> String {
    let occ = occurrence.max(1);
    if !automation_id.is_empty() {
        if occ > 1 {
            format!("aid:{role}:{automation_id}#{occ}")
        } else {
            format!("aid:{role}:{automation_id}")
        }
    } else if !digest.is_empty() {
        if occ > 1 {
            format!("el:{role}:{digest}#{occ}")
        } else {
            format!("el:{role}:{digest}")
        }
    } else {
        format!("el:{role}:unnamed#{occ}")
    }
}

/// Returns true for generic layout containers that carry no semantic meaning when unnamed and non-interactive.
pub fn is_prunable_wrapper(
    role: &str,
    name: &str,
    value: Option<&str>,
    actions: &[String],
    is_focused: bool,
) -> bool {
    if is_focused || !name.trim().is_empty() || !actions.is_empty() {
        return false;
    }
    if value.map(|v| !v.is_empty()).unwrap_or(false) {
        return false;
    }
    matches!(
        role.to_ascii_lowercase().as_str(),
        "pane" | "group" | "custom" | "axgroup" | "axsplitgroup" | "axscrollarea"
    )
}

/// Formats one compact AX tree line for an element.
pub fn format_element_line(depth: usize, rec: &ElementRecord, window_bounds: Rect) -> String {
    let indent = "  ".repeat(depth);
    let mut line = format!("{indent}[{}] {}", rec.index, rec.role);
    if !rec.name.is_empty() {
        let clean = rec.name.replace(['\r', '\n'], " ");
        line.push_str(&format!(" \"{clean}\""));
    }
    if let Some(ref val) = rec.value {
        let shown = redact_if_password(val, rec.is_password).replace(['\r', '\n'], " ");
        if !shown.is_empty() {
            line.push_str(&format!(" val=\"{shown}\""));
        }
    }
    if let Some(ref ts) = rec.toggle_state {
        if !ts.is_empty() {
            line.push_str(&format!(" ({ts})"));
        }
    }
    if !rec.is_enabled {
        line.push_str(" (disabled)");
    }
    if rec.is_focused {
        line.push_str(" (focused)");
    }
    if let Some(b) = rec.bounds {
        let lx = (b.x - window_bounds.x).round() as i64;
        let ly = (b.y - window_bounds.y).round() as i64;
        let lw = b.width.round() as i64;
        let lh = b.height.round() as i64;
        line.push_str(&format!(" {{{lx},{ly},{lw},{lh}}}"));
    }
    if !rec.actions.is_empty() {
        line.push_str(&format!(" [{}]", rec.actions.join(",")));
    }
    line
}

pub fn hash_tree_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

pub fn format_snapshot_header(snap: &AppSnapshot) -> String {
    let mut out = String::new();
    let display_suffix = match (snap.window.display_id.as_deref(), snap.window.scale_factor) {
        (Some(did), Some(sf)) => format!(" on {did} ({sf:.2}x DPI)"),
        (Some(did), None) => format!(" on {did}"),
        _ => String::new(),
    };
    out.push_str(&format!(
        "App: {} (PID {})\nWindow: [{}] \"{}\" {{x:{:.0}, y:{:.0}, w:{:.0}, h:{:.0}}}{display_suffix} (tree bounds are window-local px)\n",
        snap.app_name,
        snap.pid,
        snap.window.window_id,
        snap.window.title,
        snap.window.bounds.x,
        snap.window.bounds.y,
        snap.window.bounds.width,
        snap.window.bounds.height,
    ));
    if let Some(ref img) = snap.image_meta {
        let budget_note = if img.budget_scaled && img.max_image_bytes > 0 {
            format!(", downscaled to fit max_image_bytes={}", img.max_image_bytes)
        } else {
            String::new()
        };
        let id_tag = if img.screenshot_id.is_empty() {
            String::new()
        } else {
            format!(" [{}]", img.screenshot_id)
        };
        let region_tag = if img.is_region { "region crop, " } else { "" };
        out.push_str(&format!(
            "Screenshot{id_tag}: {}x{} {} ({region_tag}offset:{:.0},{:.0}, scale_x:{:.3}, scale_y:{:.3}, {} bytes{budget_note})\n",
            img.width,
            img.height,
            img.mime_type,
            img.offset_x,
            img.offset_y,
            img.scale_x,
            img.scale_y,
            img.raw_bytes
        ));
    }
    if let Some(ref focus) = snap.focused_summary {
        out.push_str(&format!("Focused: {focus}\n"));
    }
    if let Some(ref sel) = snap.selected_text {
        if !sel.is_empty() {
            out.push_str(&format!("Selected: \"{sel}\"\n"));
        }
    }
    if snap.truncated_by_nodes && snap.truncated_by_depth {
        out.push_str(&format!(
            "Note: Accessibility tree truncated at {} kept nodes (max_tree_nodes and max_tree_depth reached; scanned {} raw nodes); pass higher max_tree_nodes and max_tree_depth for the full tree.\n",
            snap.elements.len(),
            snap.visited_nodes
        ));
    } else if snap.truncated_by_depth {
        out.push_str(&format!(
            "Note: Accessibility tree truncated by max_tree_depth (showing {} kept nodes, scanned {} raw nodes); pass a higher max_tree_depth for deeper nodes.\n",
            snap.elements.len(),
            snap.visited_nodes
        ));
    } else if snap.truncated || snap.truncated_by_nodes {
        out.push_str(&format!(
            "Note: Accessibility tree truncated at {} kept nodes (scanned {} raw nodes); pass a higher max_tree_nodes for the full tree.\n",
            snap.elements.len(),
            snap.visited_nodes
        ));
    }
    if let Some(ref note) = snap.note {
        out.push_str(&format!("Note: {note}\n"));
    }
    if snap.ax_included {
        out.push_str("\nAccessibility Tree:\n");
        if snap.tree_text.is_empty() {
            out.push_str("(empty)\n");
        } else {
            out.push_str(&snap.tree_text);
            if !snap.tree_text.ends_with('\n') {
                out.push('\n');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_text_is_utf8_safe_and_truncates_with_ellipsis() {
        let s = "Hello 世界 Desktop Pilot";
        assert_eq!(limit_text(s, TextLimit::Chars(8)), "Hello 世界...");
        assert_eq!(limit_text("short", TextLimit::Default500), "short");
        assert_eq!(limit_text(s, TextLimit::Max), s);
    }

    #[test]
    fn password_redaction_and_wrapper_pruning_work() {
        assert_eq!(redact_if_password("s3cr3t", true), "[REDACTED]");
        assert_eq!(redact_if_password("visible", false), "visible");

        assert!(is_prunable_wrapper("Pane", "", None, &[], false));
        assert!(!is_prunable_wrapper("Pane", "Toolbar", None, &[], false));
        assert!(!is_prunable_wrapper("Button", "", None, &[], false));
        assert!(!is_prunable_wrapper(
            "Pane",
            "",
            None,
            &["invoke".into()],
            false
        ));
    }

    #[test]
    fn format_element_line_renders_compact_output() {
        let rec = ElementRecord {
            index: 3,
            element_id: "rt:1.2".into(),
            runtime_id: vec![1, 2],
            automation_id: "btnSave".into(),
            name: "Save".into(),
            name_digest: name_digest("Save"),
            role: "Button".into(),
            class_name: "Button".into(),
            value: None,
            is_enabled: true,
            is_focused: false,
            is_password: false,
            toggle_state: None,
            native_hwnd: 0,
            window_hwnd: 100,
            bounds: Some(Rect {
                x: 110.0,
                y: 220.0,
                width: 80.0,
                height: 30.0,
            }),
            actions: vec!["invoke".into()],
        };
        let win = Rect {
            x: 100.0,
            y: 200.0,
            width: 800.0,
            height: 600.0,
        };
        let line = format_element_line(1, &rec, win);
        assert_eq!(line, "  [3] Button \"Save\" {10,20,80,30} [invoke]");
    }
}
