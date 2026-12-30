use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::image_enc::{ImageFormat, DEFAULT_MAX_IMAGE_EDGE};
use crate::keys::Modifier;
use crate::model::{
    ActionReceipt, AppInfo, AppSnapshot, CoordSpace, DesktopError, DisplayInfo, DisplayLayout,
    ElementAtPointResult, ElementRecord, FocusedElementResult, ImageMeta, Rect, RegionSpec,
    ReturnStateMode, TextLimit, WindowInfo,
};
use crate::overlay_render::AnnotationShape;
use crate::safety::SafetyMode;
use crate::session::SessionStore;

pub mod common;
#[cfg(target_os = "windows")]
pub mod windows;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "linux")]
pub mod linux_events;

#[derive(Debug, Clone)]
pub struct DesktopConfig {
    pub allow_global_input: bool,
    pub default_max_image_edge: u32,
    pub default_return_state: ReturnStateMode,
    pub safety_gate: bool,
    pub safety_mode: SafetyMode,
    pub verify_visual_patch: bool,
    pub skip_post_sleep: bool,
    pub event_settle: bool,
    pub sensitive_app_denylist: Vec<String>,
    pub allowed_apps: Vec<String>,
    pub read_only: bool,
    pub delimit_untrusted_content: bool,
    pub kill_latched: Option<Arc<AtomicBool>>,
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self::from_env_map(&BTreeMap::new())
    }
}

impl DesktopConfig {
    pub fn from_env_map(env_map: &BTreeMap<String, String>) -> Self {
        let allow_global = env_flag_opt(env_map, "WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT")
            .or_else(|| env_flag_opt(env_map, "OPEN_COMPUTER_USE_ALLOW_GLOBAL_POINTER_FALLBACKS"))
            .unwrap_or(true);
        let max_edge = env_u32(env_map, "WAYSTONE_DESKTOP_MAX_IMAGE_EDGE")
            .filter(|&v| v >= 256)
            .unwrap_or(DEFAULT_MAX_IMAGE_EDGE);
        let legacy_gate = env_flag_opt(env_map, "WAYSTONE_DESKTOP_SAFETY_GATE");
        let mode_raw = env_map
            .get("WAYSTONE_DESKTOP_SAFETY_MODE")
            .cloned()
            .or_else(|| std::env::var("WAYSTONE_DESKTOP_SAFETY_MODE").ok());
        let safety_mode = SafetyMode::parse(mode_raw.as_deref(), legacy_gate);
        let safety_gate = safety_mode.is_strict();
        let verify_visual_patch =
            env_flag_opt(env_map, "WAYSTONE_DESKTOP_VERIFY_PATCH").unwrap_or(safety_gate);
        let sensitive_app_denylist = env_map
            .get("WAYSTONE_DESKTOP_SENSITIVE_APPS")
            .cloned()
            .or_else(|| std::env::var("WAYSTONE_DESKTOP_SENSITIVE_APPS").ok())
            .map(|s| {
                s.split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let allowed_apps = env_map
            .get("WAYSTONE_DESKTOP_ALLOWED_APPS")
            .cloned()
            .or_else(|| std::env::var("WAYSTONE_DESKTOP_ALLOWED_APPS").ok())
            .map(|s| {
                s.split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let read_only = env_flag_opt(env_map, "WAYSTONE_DESKTOP_READ_ONLY").unwrap_or(false);
        let delimit_untrusted_content = env_flag_opt(env_map, "WAYSTONE_DESKTOP_DELIMIT_UNTRUSTED")
            .unwrap_or(safety_mode.is_active());
        let event_settle = env_flag_opt(env_map, "WAYSTONE_DESKTOP_EVENT_SETTLE").unwrap_or(true);
        let default_return_state = env_map
            .get("WAYSTONE_DESKTOP_DEFAULT_RETURN_STATE")
            .cloned()
            .or_else(|| std::env::var("WAYSTONE_DESKTOP_DEFAULT_RETURN_STATE").ok())
            .and_then(|raw| ReturnStateMode::parse(Some(&raw), ReturnStateMode::None).ok())
            .unwrap_or(ReturnStateMode::None);
        Self {
            allow_global_input: allow_global,
            default_max_image_edge: max_edge,
            default_return_state,
            safety_gate,
            safety_mode,
            verify_visual_patch,
            skip_post_sleep: false,
            event_settle,
            sensitive_app_denylist,
            allowed_apps,
            read_only,
            delimit_untrusted_content,
            kill_latched: None,
        }
    }
}

fn env_flag_opt(env_map: &BTreeMap<String, String>, key: &str) -> Option<bool> {
    let raw = env_map
        .get(key)
        .cloned()
        .or_else(|| std::env::var(key).ok())?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "0" | "false" | "no" | "off" => Some(false),
        "1" | "true" | "yes" | "on" => Some(true),
        _ => None,
    }
}

fn env_u32(env_map: &BTreeMap<String, String>, key: &str) -> Option<u32> {
    let raw = env_map
        .get(key)
        .cloned()
        .or_else(|| std::env::var(key).ok())?;
    raw.trim().parse::<u32>().ok()
}

#[derive(Debug, Clone)]
pub struct GetStateParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub include_ax: bool,
    pub include_screenshot: bool,
    pub text_limit: TextLimit,
    pub max_tree_nodes: usize,
    pub max_tree_depth: usize,
    pub max_image_edge: u32,
    pub image_format: ImageFormat,
    pub max_image_bytes: usize,
    pub region: Option<Rect>,
    pub region_spec: Option<RegionSpec>,
    pub since_tree_hash: Option<u64>,
    pub since_image_hash: Option<String>,
    pub only_if_changed: bool,
    pub private_window_only: bool,
    pub interactive_only: bool,
    pub include_ocr: bool,
    pub diff_crop: bool,
    pub som_overlay: bool,
    pub diff_only: bool,
}

#[derive(Debug, Clone)]
pub struct FocusWindowParams {
    pub app: String,
    pub window_id: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct CaptureScreenParams {
    pub display: Option<String>,
    pub max_image_edge: u32,
    pub image_format: ImageFormat,
    pub max_image_bytes: usize,
    pub region: Option<Rect>,
    pub region_spec: Option<RegionSpec>,
    pub since_image_hash: Option<String>,
    pub only_if_changed: bool,
    pub private_app: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ScreenCapture {
    pub display_id: String,
    pub bounds: Rect,
    pub scale_factor: f64,
    pub displays: Vec<DisplayInfo>,
    pub image_meta: ImageMeta,
    pub screenshot_base64: String,
    pub unchanged: bool,
}

#[derive(Debug, Clone)]
pub struct MoveWindowParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub display: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ManageWindowParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub action: String,
    pub confirm: bool,
}

#[derive(Debug, Clone)]
pub struct ClipboardParams {
    pub action: String,
    pub text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct QueryParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub text: Option<String>,
    pub role: Option<String>,
    pub automation_id: Option<String>,
    pub exact: bool,
    pub limit: usize,
}

#[derive(Debug, Clone)]
pub struct QueryResult {
    pub app_name: String,
    pub pid: u32,
    pub window_id: i64,
    pub window_bounds: Rect,
    pub matches: Vec<ElementRecord>,
    pub visited_nodes: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct ClickParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub element_index: Option<usize>,
    pub element_id: Option<String>,
    pub ocr_text: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
    pub click_count: u32,
    pub mouse_button: String,
    pub click_method: String,
    pub modifiers: Vec<Modifier>,
    pub confirm: bool,
    pub verify_patch: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct HoverParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub element_index: Option<usize>,
    pub element_id: Option<String>,
    pub ocr_text: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
    pub dwell_ms: u64,
    pub hover_method: String,
}

#[derive(Debug, Clone)]
pub struct SecondaryActionParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub element_index: Option<usize>,
    pub element_id: Option<String>,
    pub action: String,
    pub confirm: bool,
}

#[derive(Debug, Clone)]
pub struct ScrollParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub element_index: Option<usize>,
    pub element_id: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
    pub direction: String,
    pub pages: f64,
}

#[derive(Debug, Clone)]
pub struct DragParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub from_element_index: Option<usize>,
    pub from_element_id: Option<String>,
    pub to_element_index: Option<usize>,
    pub to_element_id: Option<String>,
    pub from_x: Option<f64>,
    pub from_y: Option<f64>,
    pub to_x: Option<f64>,
    pub to_y: Option<f64>,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
    pub mouse_button: String,
    pub modifiers: Vec<Modifier>,
    pub steps: u32,
    pub duration_ms: u64,
    pub confirm: bool,
}

#[derive(Debug, Clone)]
pub struct TypeTextParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub text: String,
    pub element_index: Option<usize>,
    pub element_id: Option<String>,
    pub key_method: String,
    pub input_mode: String,
    pub clear_first: bool,
    pub submit: bool,
    pub confirm: bool,
}

#[derive(Debug, Clone)]
pub struct ElementAtPointParams {
    pub app: Option<String>,
    pub window_id: Option<i64>,
    pub x: f64,
    pub y: f64,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FocusedElementParams {
    pub app: Option<String>,
    pub window_id: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct PressKeyParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub key: String,
    pub key_method: String,
    pub confirm: bool,
}

#[derive(Debug, Clone)]
pub struct SetValueParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub element_index: Option<usize>,
    pub element_id: Option<String>,
    pub value: String,
    pub confirm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotateAction {
    Draw,
    Clear,
}

#[derive(Debug, Clone)]
pub struct AnnotationItem {
    pub app: Option<String>,
    pub window_id: Option<i64>,
    pub element_index: Option<usize>,
    pub element_id: Option<String>,
    pub shape: AnnotationShape,
    pub label: Option<String>,
    pub color: Option<String>,
    pub step: Option<u32>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub to_x: Option<f64>,
    pub to_y: Option<f64>,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AnnotateParams {
    pub action: AnnotateAction,
    pub items: Vec<AnnotationItem>,
    pub duration_ms: u64,
}

pub fn list_displays() -> Result<DisplayLayout, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::list_displays();
    #[cfg(target_os = "macos")]
    return macos::list_displays();
    #[cfg(target_os = "linux")]
    return linux::list_displays();
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    Err(DesktopError::not_supported(
        "Desktop Pilot is not supported on this OS",
    ))
}

pub fn list_apps() -> Result<Vec<AppInfo>, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::list_apps();
    #[cfg(target_os = "macos")]
    return macos::list_apps();
    #[cfg(target_os = "linux")]
    return linux::list_apps();
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    Err(DesktopError::not_supported(
        "Desktop Pilot is not supported on this OS",
    ))
}

pub fn list_windows(app: &str, display: Option<&str>) -> Result<Vec<WindowInfo>, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::list_windows(app, display);
    #[cfg(target_os = "macos")]
    return macos::list_windows(app, display);
    #[cfg(target_os = "linux")]
    return linux::list_windows(app, display);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (app, display);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn clear_overlays() {
    #[cfg(target_os = "windows")]
    windows::clear_overlays();
    #[cfg(target_os = "macos")]
    macos::clear_overlays();
    #[cfg(target_os = "linux")]
    linux::clear_overlays();
}

pub fn check_window_alive(app: &str, window_id: i64) -> Result<(), DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::check_window_alive(app, window_id);
    #[cfg(target_os = "macos")]
    return macos::check_window_alive(app, window_id);
    #[cfg(target_os = "linux")]
    return linux::check_window_alive(app, window_id);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (app, window_id);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn get_app_state(
    params: &GetStateParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<AppSnapshot, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::get_app_state(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::get_app_state(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::get_app_state(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn query_elements(
    params: &QueryParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<QueryResult, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::query_elements(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::query_elements(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::query_elements(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn click(
    params: &ClickParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::click(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::click(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::click(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn perform_secondary_action(
    params: &SecondaryActionParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::perform_secondary_action(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::perform_secondary_action(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::perform_secondary_action(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn scroll(
    params: &ScrollParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::scroll(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::scroll(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::scroll(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn drag(
    params: &DragParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::drag(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::drag(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::drag(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn type_text(
    params: &TypeTextParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::type_text(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::type_text(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::type_text(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn press_key(
    params: &PressKeyParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::press_key(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::press_key(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::press_key(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn set_value(
    params: &SetValueParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::set_value(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::set_value(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::set_value(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn focus_window(
    params: &FocusWindowParams,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::focus_window(params, session);
    #[cfg(target_os = "macos")]
    return macos::focus_window(params, session);
    #[cfg(target_os = "linux")]
    return linux::focus_window(params, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn capture_screen(
    params: &CaptureScreenParams,
    session: &SessionStore,
) -> Result<ScreenCapture, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::capture_screen(params, session);
    #[cfg(target_os = "macos")]
    return macos::capture_screen(params, session);
    #[cfg(target_os = "linux")]
    return linux::capture_screen(params, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn element_at_point(
    params: &ElementAtPointParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ElementAtPointResult, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::element_at_point(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::element_at_point(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::element_at_point(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn get_focused_element(
    params: &FocusedElementParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<FocusedElementResult, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::get_focused_element(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::get_focused_element(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::get_focused_element(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn move_window(
    params: &MoveWindowParams,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::move_window(params, session);
    #[cfg(target_os = "macos")]
    return macos::move_window(params, session);
    #[cfg(target_os = "linux")]
    return linux::move_window(params, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn hover(
    params: &HoverParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::hover(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::hover(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::hover(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn annotate_screen(
    params: &AnnotateParams,
    session: &SessionStore,
) -> Result<String, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::annotate_screen(params, session);
    #[cfg(target_os = "macos")]
    return macos::annotate_screen(params, session);
    #[cfg(target_os = "linux")]
    return linux::annotate_screen(params, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn manage_window(
    params: &ManageWindowParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::manage_window(params, cfg, session);
    #[cfg(target_os = "macos")]
    return macos::manage_window(params, cfg, session);
    #[cfg(target_os = "linux")]
    return linux::manage_window(params, cfg, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn clipboard_op(
    params: &ClipboardParams,
    cfg: &DesktopConfig,
) -> Result<String, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::clipboard_op(params, cfg);
    #[cfg(target_os = "macos")]
    return macos::clipboard_op(params, cfg);
    #[cfg(target_os = "linux")]
    return linux::clipboard_op(params, cfg);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, cfg);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}
