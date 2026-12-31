use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_elevated: bool,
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_elevated: bool,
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
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub expand_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub is_selected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub is_read_only: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_offscreen: bool,
    pub native_hwnd: i64,
    pub window_hwnd: i64,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub bounds: Option<Rect>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub actions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct RegionSpec {
    pub rect: Rect,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElementAtPointResult {
    pub screen_x: f64,
    pub screen_y: f64,
    pub window_id: Option<i64>,
    pub pid: Option<u32>,
    pub app_name: Option<String>,
    pub is_occluded: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub occluding_window_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub occluding_pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub element: Option<ElementRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FocusedElementResult {
    pub app_name: Option<String>,
    pub pid: Option<u32>,
    pub window_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub element: Option<ElementRecord>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub selected_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub caret_rect: Option<Rect>,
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_regions: Vec<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_ratio: Option<f64>,
    #[serde(skip, default)]
    pub patch_grid: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionTraceEntry {
    pub timestamp_ms: u64,
    pub tool: String,
    pub app: String,
    pub window_id: Option<i64>,
    pub summary: String,
    pub ok: bool,
    pub duration_ms: u64,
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
    pub unchanged: bool,
    pub ax_delta_summary: Option<String>,
    pub cursor_pos: Option<(i32, i32)>,
    pub cursor_shape: Option<String>,
    pub caret_rect: Option<Rect>,
    pub diff_only_rendered: bool,
    pub delimit_untrusted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoordSpace {
    #[default]
    Window,
    Screenshot,
    Screen,
    Normalized,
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
            "normalized" => Ok(Self::Normalized),
            other => Err(DesktopError::invalid_args(format!(
                "Invalid coord_space `{other}` (expected `window`, `screenshot`, `screen`, or `normalized`)"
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
    Ax,
    Full,
    #[default]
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

/// Sanitizes untrusted user-supplied identifiers (e.g. `app`, `display`) before
/// echoing them in error messages: strips control characters/NUL, collapses
/// whitespace, replaces HTML angle brackets, and caps length at 64 chars.
pub fn sanitize_error_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(68));
    let mut prev_ws = false;
    let mut count = 0usize;
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        let mapped = match ch {
            '<' | '>' => '?',
            c if c.is_whitespace() => {
                if prev_ws || out.is_empty() {
                    continue;
                }
                prev_ws = true;
                ' '
            }
            c => {
                prev_ws = false;
                c
            }
        };
        if count >= 64 {
            out.push_str("...");
            break;
        }
        out.push(mapped);
        count += 1;
    }
    out.trim_end().to_string()
}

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
        redact_secrets_in_text(value).into_owned()
    }
}

fn is_tok_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b'/' | b'=')
}

/// Linear-time zero-alloc-fast-path scrubber for accidental API keys, bearer tokens, JWTs,
/// and URL credentials that may appear in accessibility labels or field values.
pub fn redact_secrets_in_text(input: &str) -> Cow<'_, str> {
    if input.len() < 10 {
        return Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out: Option<String> = None;
    let mut i = 0usize;
    let mut copied_up_to = 0usize;

    while i < bytes.len() {
        let rem = &bytes[i..];
        let at_word_start = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();

        // 1. URL credentials: scheme://user:pass@host
        if rem.starts_with(b"://") {
            let mut j = i + 3;
            let mut at_pos = None;
            let mut colon_pos = None;
            while j < bytes.len() && !bytes[j].is_ascii_whitespace() {
                if bytes[j] == b':' && colon_pos.is_none() {
                    colon_pos = Some(j);
                } else if bytes[j] == b'@' {
                    at_pos = Some(j);
                    break;
                }
                j += 1;
            }
            if let (Some(c), Some(a)) = (colon_pos, at_pos) {
                if c > i + 3 && a > c + 1 {
                    let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
                    buf.push_str(&input[copied_up_to..i + 3]);
                    buf.push_str("[REDACTED]");
                    buf.push_str(&input[a..a + 1]);
                    i = a + 1;
                    copied_up_to = i;
                    continue;
                }
            }
        }

        // 2. Bearer / Basic <token>
        if at_word_start && (rem.len() >= 7) {
            let scheme_len = if rem.get(..6).is_some_and(|s| s.eq_ignore_ascii_case(b"bearer"))
                && bytes.get(i + 6).is_some_and(|b| b.is_ascii_whitespace())
            {
                Some(6)
            } else if rem.get(..5).is_some_and(|s| s.eq_ignore_ascii_case(b"basic"))
                && bytes.get(i + 5).is_some_and(|b| b.is_ascii_whitespace())
            {
                Some(5)
            } else {
                None
            };
            if let Some(slen) = scheme_len {
                let mut ws = i + slen;
                while ws < bytes.len() && bytes[ws].is_ascii_whitespace() {
                    ws += 1;
                }
                let mut end = ws;
                while end < bytes.len() && is_tok_char(bytes[end]) {
                    end += 1;
                }
                if end.saturating_sub(ws) >= 8 {
                    let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
                    buf.push_str(&input[copied_up_to..ws]);
                    buf.push_str("[REDACTED]");
                    i = end;
                    copied_up_to = i;
                    continue;
                }
            }
        }

        // 2b. PEM Private Key blocks
        if rem.starts_with(b"-----BEGIN ") {
            if let Some(hdr_end) = input[i..].find("PRIVATE KEY-----") {
                let after_hdr = i + hdr_end + "PRIVATE KEY-----".len();
                let block_end = input[after_hdr..]
                    .find("-----END ")
                    .and_then(|e| {
                        input[after_hdr + e..]
                            .find("-----")
                            .map(|_| after_hdr + e)
                    })
                    .and_then(|e| {
                        input[e + 9..]
                            .find("-----")
                            .map(|tail| e + 9 + tail + 5)
                    })
                    .unwrap_or(bytes.len());
                let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
                buf.push_str(&input[copied_up_to..i]);
                buf.push_str("[REDACTED_PRIVATE_KEY]");
                i = block_end;
                copied_up_to = i;
                continue;
            }
        }

        // 3. Prefixed API keys & JWTs
        if at_word_start {
            let mut matched_len = 0usize;
            if rem.starts_with(b"sk-ws-") {
                let mut end = i + 6;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-') {
                    end += 1;
                }
                if end - i >= 10 {
                    matched_len = end - i;
                }
            } else if rem.starts_with(b"sk-") || rem.starts_with(b"vck_") {
                let mut end = i + 3;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-') {
                    end += 1;
                }
                let min_len = if rem.starts_with(b"vck_") { 20 } else { 12 };
                if end - i >= min_len {
                    matched_len = end - i;
                }
            } else if rem.starts_with(b"AKIA") || rem.starts_with(b"ASIA") {
                let mut end = i + 4;
                while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                    end += 1;
                }
                if end - i >= 20 {
                    matched_len = end - i;
                }
            } else if rem.starts_with(b"github_pat_") || rem.starts_with(b"glpat-") {
                let prefix_len = if rem.starts_with(b"github_pat_") { 11 } else { 6 };
                let mut end = i + prefix_len;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-') {
                    end += 1;
                }
                if end - i >= 24 {
                    matched_len = end - i;
                }
            } else if rem.starts_with(b"npm_") || rem.starts_with(b"hf_") {
                let prefix_len = if rem.starts_with(b"npm_") { 4 } else { 3 };
                let mut end = i + prefix_len;
                while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                    end += 1;
                }
                if end - i >= 20 {
                    matched_len = end - i;
                }
            } else if rem.starts_with(b"AIza") {
                let mut end = i + 4;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-') {
                    end += 1;
                }
                if end - i >= 34 {
                    matched_len = end - i;
                }
            } else if rem.starts_with(b"ghp_")
                || rem.starts_with(b"gho_")
                || rem.starts_with(b"ghu_")
                || rem.starts_with(b"ghs_")
                || rem.starts_with(b"ghr_")
            {
                let mut end = i + 4;
                while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                    end += 1;
                }
                if end - i >= 24 {
                    matched_len = end - i;
                }
            } else if rem.starts_with(b"xoxb-")
                || rem.starts_with(b"xoxp-")
                || rem.starts_with(b"xoxa-")
                || rem.starts_with(b"xoxr-")
                || rem.starts_with(b"xoxs-")
            {
                let mut end = i + 5;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-') {
                    end += 1;
                }
                if end - i >= 17 {
                    matched_len = end - i;
                }
            } else if rem.starts_with(b"eyJ") {
                let mut end = i + 3;
                let mut dots = 0usize;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-' || bytes[end] == b'.')
                {
                    if bytes[end] == b'.' {
                        dots += 1;
                    }
                    end += 1;
                }
                if dots == 2 && end - i >= 24 {
                    matched_len = end - i;
                }
            }

            if matched_len > 0 {
                let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
                buf.push_str(&input[copied_up_to..i]);
                buf.push_str("[REDACTED]");
                i += matched_len;
                copied_up_to = i;
                continue;
            }
        }

        // Advance by one UTF-8 char
        let ch_len = input[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += ch_len;
    }

    match out {
        None => Cow::Borrowed(input),
        Some(mut buf) => {
            buf.push_str(&input[copied_up_to..]);
            Cow::Owned(buf)
        }
    }
}

/// Computes a compact 1-line AX delta summary between two element snapshots.
pub fn compute_ax_delta_summary(prev: &[ElementRecord], curr: &[ElementRecord]) -> String {
    use std::collections::HashMap;
    let mut prev_map: HashMap<&str, &ElementRecord> = HashMap::with_capacity(prev.len());
    for e in prev {
        if !e.element_id.is_empty() {
            prev_map.insert(e.element_id.as_str(), e);
        }
    }
    let mut curr_map: HashMap<&str, &ElementRecord> = HashMap::with_capacity(curr.len());
    for e in curr {
        if !e.element_id.is_empty() {
            curr_map.insert(e.element_id.as_str(), e);
        }
    }
    let mut added = 0usize;
    let mut changed = 0usize;
    for (id, c) in &curr_map {
        match prev_map.get(id) {
            None => added += 1,
            Some(p) => {
                if element_state_changed(p, c) {
                    changed += 1;
                }
            }
        }
    }
    let removed = prev_map.keys().filter(|id| !curr_map.contains_key(*id)).count();
    if added == 0 && removed == 0 && changed == 0 {
        "no structural changes".to_string()
    } else {
        format!("+{added} added, -{removed} removed, ~{changed} changed")
    }
}

fn element_state_changed(p: &ElementRecord, c: &ElementRecord) -> bool {
    p.name != c.name
        || p.value != c.value
        || p.toggle_state != c.toggle_state
        || p.expand_state != c.expand_state
        || p.is_selected != c.is_selected
        || p.is_read_only != c.is_read_only
        || p.is_enabled != c.is_enabled
        || p.is_focused != c.is_focused
}

/// Computes an incremental accessibility tree diff (`+` added, `~` changed, `-` removed)
/// suitable for `diff_only: true` mode so multi-turn workflows avoid re-emitting unchanged trees.
pub fn compute_ax_diff_tree(
    prev: &[ElementRecord],
    curr: &[ElementRecord],
    window_bounds: Rect,
) -> String {
    use std::collections::HashMap;
    let mut prev_map: HashMap<&str, &ElementRecord> = HashMap::with_capacity(prev.len());
    for e in prev {
        if !e.element_id.is_empty() {
            prev_map.insert(e.element_id.as_str(), e);
        }
    }
    let mut curr_ids: HashMap<&str, ()> = HashMap::with_capacity(curr.len());
    let mut out = Vec::new();
    for c in curr {
        if c.element_id.is_empty() {
            continue;
        }
        curr_ids.insert(c.element_id.as_str(), ());
        match prev_map.get(c.element_id.as_str()) {
            None => {
                out.push(format!("+ {}", format_element_line(0, c, window_bounds)));
            }
            Some(p) if element_state_changed(p, c) => {
                out.push(format!("~ {}", format_element_line(0, c, window_bounds)));
            }
            Some(_) => {}
        }
    }
    for p in prev {
        if !p.element_id.is_empty() && !curr_ids.contains_key(p.element_id.as_str()) {
            let label = if p.name.is_empty() {
                String::new()
            } else {
                format!(" \"{}\"", p.name.replace(['\r', '\n'], " "))
            };
            out.push(format!(
                "- [{}] {}{} ({})",
                p.index, p.role, label, p.element_id
            ));
        }
    }
    if out.is_empty() {
        "(no accessibility changes)".to_string()
    } else {
        out.join("\n")
    }
}

/// Short 8-hex-char FNV-1a digest of an element name for stable re-identification.
pub fn name_digest(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in name.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let folded = ((h >> 32) ^ h) as u32;
    format!("{folded:08x}")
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

/// Returns true for leaf static text nodes that duplicate their parent control's accessible label.
pub fn is_redundant_child_text(
    role: &str,
    name: &str,
    value: Option<&str>,
    actions: &[String],
    is_focused: bool,
    parent_name: &str,
) -> bool {
    !is_focused
        && actions.is_empty()
        && value.unwrap_or("").is_empty()
        && !parent_name.is_empty()
        && matches!(role, "Text" | "AXStaticText")
        && name.trim() == parent_name.trim()
}

/// Returns true for interactive, editable, selectable, or focused controls (used by `interactive_only`).
pub fn is_interactive_or_stateful(
    role: &str,
    actions: &[String],
    value: Option<&str>,
    is_focused: bool,
) -> bool {
    is_focused
        || !actions.is_empty()
        || value.is_some_and(|v| !v.is_empty())
        || matches!(
            role,
            "Button"
                | "Edit"
                | "CheckBox"
                | "RadioButton"
                | "ComboBox"
                | "ListItem"
                | "MenuItem"
                | "TabItem"
                | "Hyperlink"
                | "Link"
                | "Slider"
                | "Spinner"
                | "SplitButton"
                | "TreeItem"
                | "DataItem"
                | "Terminal"
                | "AXButton"
                | "AXTextField"
                | "AXTextArea"
                | "AXCheckBox"
                | "AXRadioButton"
                | "AXPopUpButton"
                | "AXComboBox"
                | "AXMenuItem"
                | "AXLink"
                | "AXSlider"
        )
}

/// Formats one compact AX tree line for an element.
pub fn format_element_line(depth: usize, rec: &ElementRecord, window_bounds: Rect) -> String {
    let indent = "  ".repeat(depth);
    let mut line = format!("{indent}[{}] {}", rec.index, rec.role);
    if !rec.name.is_empty() {
        if rec.name.contains(['\r', '\n']) {
            let clean = rec.name.replace(['\r', '\n'], " ");
            line.push_str(&format!(" \"{clean}\""));
        } else {
            line.push_str(&format!(" \"{}\"", rec.name));
        }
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
    if let Some(ref es) = rec.expand_state {
        if !es.is_empty() {
            line.push_str(&format!(" ({es})"));
        }
    }
    if rec.is_selected == Some(true) {
        line.push_str(" (selected)");
    }
    if rec.is_read_only == Some(true) {
        line.push_str(" (read-only)");
    }
    if rec.is_offscreen {
        line.push_str(" (offscreen)");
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
        "App: {} (PID {})\nWindow: [{}] \"{}\" {{x:{:.0}, y:{:.0}, w:{:.0}, h:{:.0}}}{display_suffix} TreeHash:{:016x} (tree bounds are window-local px)\n",
        snap.app_name,
        snap.pid,
        snap.window.window_id,
        snap.window.title,
        snap.window.bounds.x,
        snap.window.bounds.y,
        snap.window.bounds.width,
        snap.window.bounds.height,
        snap.tree_hash,
    ));
    if snap.unchanged {
        out.push_str(&format!(
            "Unchanged: true (tree_hash={:016x})\n",
            snap.tree_hash
        ));
        if let Some(ref img) = snap.image_meta {
            if !img.image_hash.is_empty() {
                out.push_str(&format!("ImageHash: {}\n", img.image_hash));
            }
        }
        return out;
    }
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
        let hash_tag = if img.image_hash.is_empty() {
            String::new()
        } else {
            format!(", hash:{}", img.image_hash)
        };
        let region_tag = if img.is_region { "region crop, " } else { "" };
        out.push_str(&format!(
            "Screenshot{id_tag}: {}x{} {} ({region_tag}offset:{:.0},{:.0}, scale_x:{:.3}, scale_y:{:.3}, {} bytes{hash_tag}{budget_note})\n",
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
    if let Some(ref delta) = snap.ax_delta_summary {
        out.push_str(&format!("Delta: {delta}\n"));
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
    if snap.window.is_elevated {
        out.push_str(
            "Warning: Target window runs elevated (Administrator/root); OS security boundaries (Windows UIPI / Linux root) may block simulated input unless Waystone runs with matching privileges.\n",
        );
    }
    if let Some(ref note) = snap.note {
        out.push_str(&format!("Note: {note}\n"));
    }
    if snap.ax_included {
        if snap.diff_only_rendered {
            out.push_str("\nAccessibility Diff (diff_only=true):\n");
        } else {
            out.push_str("\nAccessibility Tree:\n");
        }
        if snap.tree_text.is_empty() {
            out.push_str("(empty)\n");
        } else {
            if snap.delimit_untrusted {
                out.push_str("<<<UNTRUSTED_DESKTOP_UI_CONTENT>>>\n");
            }
            out.push_str(&snap.tree_text);
            if !snap.tree_text.ends_with('\n') {
                out.push('\n');
            }
            if snap.delimit_untrusted {
                out.push_str("<<<END_UNTRUSTED_DESKTOP_UI_CONTENT>>>\n");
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
            expand_state: None,
            is_selected: None,
            is_read_only: None,
            is_offscreen: false,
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

    #[test]
    fn redact_secrets_scrubs_tokens_and_preserves_normal_text() {
        assert_eq!(
            redact_secrets_in_text("Key: sk-proj-abc1234567890xyz"),
            "Key: [REDACTED]"
        );
        assert_eq!(
            redact_secrets_in_text("token sk-ws-1234567890abcdef done"),
            "token [REDACTED] done"
        );
        assert_eq!(
            redact_secrets_in_text("Auth Bearer eyJhbGciOiJIUzI1NiJ9.payload123.sig456"),
            "Auth Bearer [REDACTED]"
        );
        assert_eq!(
            redact_secrets_in_text("https://alice:s3cr3tpass@example.com/api"),
            "https://[REDACTED]@example.com/api"
        );
        let clean_ok = redact_secrets_in_text("Save & Continue (12 items)");
        assert!(matches!(clean_ok, Cow::Borrowed(_)));
        assert_eq!(clean_ok, "Save & Continue (12 items)");
        assert_eq!(CoordSpace::parse(Some("normalized")).unwrap(), CoordSpace::Normalized);
        assert_eq!(name_digest("Save").len(), 8);
        assert!(is_redundant_child_text("Text", "Save", None, &[], false, "Save"));
        assert!(!is_redundant_child_text("Button", "Save", None, &[], false, "Save"));
    }
}
