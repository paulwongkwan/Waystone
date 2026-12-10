use std::collections::BTreeMap;

use crate::image_enc::{ImageFormat, DEFAULT_MAX_IMAGE_EDGE};
use crate::model::{
    ActionReceipt, AppInfo, AppSnapshot, CoordSpace, DesktopError, DisplayInfo, DisplayLayout,
    ElementRecord, ImageMeta, Rect, ReturnStateMode, TextLimit, WindowInfo,
};
use crate::session::SessionStore;

#[cfg(target_os = "windows")]
pub mod windows;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "linux")]
pub mod linux;

#[derive(Debug, Clone)]
pub struct DesktopConfig {
    pub allow_global_input: bool,
    pub default_max_image_edge: u32,
    pub default_return_state: ReturnStateMode,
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
        Self {
            allow_global_input: allow_global,
            default_max_image_edge: max_edge,
            default_return_state: ReturnStateMode::Ax,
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
}

#[derive(Debug, Clone)]
pub struct ScreenCapture {
    pub display_id: String,
    pub bounds: Rect,
    pub scale_factor: f64,
    pub displays: Vec<DisplayInfo>,
    pub image_meta: ImageMeta,
    pub screenshot_base64: String,
}

#[derive(Debug, Clone)]
pub struct MoveWindowParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub x: i32,
    pub y: i32,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub display: Option<String>,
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
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
    pub click_count: u32,
    pub mouse_button: String,
    pub click_method: String,
}

#[derive(Debug, Clone)]
pub struct SecondaryActionParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub element_index: usize,
    pub element_id: Option<String>,
    pub action: String,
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
    pub from_x: f64,
    pub from_y: f64,
    pub to_x: f64,
    pub to_y: f64,
    pub coord_space: CoordSpace,
    pub screenshot_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TypeTextParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub text: String,
    pub element_index: Option<usize>,
    pub element_id: Option<String>,
    pub key_method: String,
}

#[derive(Debug, Clone)]
pub struct PressKeyParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub key: String,
    pub key_method: String,
}

#[derive(Debug, Clone)]
pub struct SetValueParams {
    pub app: String,
    pub window_id: Option<i64>,
    pub element_index: usize,
    pub element_id: Option<String>,
    pub value: String,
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

pub fn get_app_state(
    params: &GetStateParams,
    session: &SessionStore,
) -> Result<AppSnapshot, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::get_app_state(params, session);
    #[cfg(target_os = "macos")]
    return macos::get_app_state(params, session);
    #[cfg(target_os = "linux")]
    return linux::get_app_state(params, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, session);
        Err(DesktopError::not_supported(
            "Desktop Pilot is not supported on this OS",
        ))
    }
}

pub fn query_elements(
    params: &QueryParams,
    session: &SessionStore,
) -> Result<QueryResult, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::query_elements(params, session);
    #[cfg(target_os = "macos")]
    return macos::query_elements(params, session);
    #[cfg(target_os = "linux")]
    return linux::query_elements(params, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, session);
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
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::perform_secondary_action(params, session);
    #[cfg(target_os = "macos")]
    return macos::perform_secondary_action(params, session);
    #[cfg(target_os = "linux")]
    return linux::perform_secondary_action(params, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, session);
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
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::set_value(params, session);
    #[cfg(target_os = "macos")]
    return macos::set_value(params, session);
    #[cfg(target_os = "linux")]
    return linux::set_value(params, session);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (params, session);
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

pub fn capture_screen(params: &CaptureScreenParams) -> Result<ScreenCapture, DesktopError> {
    #[cfg(target_os = "windows")]
    return windows::capture_screen(params);
    #[cfg(target_os = "macos")]
    return macos::capture_screen(params);
    #[cfg(target_os = "linux")]
    return linux::capture_screen(params);
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = params;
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
