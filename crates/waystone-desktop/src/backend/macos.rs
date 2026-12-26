#![allow(non_snake_case, non_upper_case_globals)]

use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::backend::{
    AnnotateAction, AnnotateParams, CaptureScreenParams, ClickParams, DesktopConfig, DragParams,
    FocusWindowParams, GetStateParams, HoverParams, MoveWindowParams, PressKeyParams, QueryParams,
    QueryResult, ScreenCapture, ScrollParams, SecondaryActionParams, SetValueParams,
    TypeTextParams,
};
use crate::image_enc::{capture_to_encoded_image, ImageFormat, DEFAULT_MAX_IMAGE_BYTES};
use crate::keys::{parse_key_spec, Modifier};
use crate::model::{
    compute_ax_delta_summary, compute_logical_element_id, format_element_line, hash_tree_text,
    is_interactive_or_stateful, is_prunable_wrapper, is_redundant_child_text, limit_text,
    name_digest, redact_secrets_in_text, ActionReceipt, AppInfo, AppSnapshot, CoordSpace,
    DeliveryStatus, DesktopError, DisplayInfo, DisplayLayout, ElementRecord, ImageMeta, Rect,
    TextLimit, WindowInfo,
};
use crate::overlay_render::{parse_color_bgra, render_annotations, ResolvedAnnotation};
use crate::safety::{self, EVENT_TAG};
use crate::session::{resolve_point_to_screen, CachedAppState, SessionStore};

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFAllocatorRef = *const c_void;
type AXUIElementRef = *const c_void;
type AXValueRef = *const c_void;
type CGImageRef = *const c_void;
type CGContextRef = *const c_void;
type CGColorSpaceRef = *const c_void;
type CGEventRef = *const c_void;
type CGEventSourceRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const i8,
        encoding: u32,
    ) -> CFStringRef;
    fn CFStringGetLength(the_string: CFStringRef) -> isize;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut i8,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> CFTypeRef;
    fn CFNumberGetValue(number: CFNumberRef, the_type: i32, value_ptr: *mut c_void) -> u8;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyActionNames(element: AXUIElementRef, names: *mut CFArrayRef) -> i32;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> i32;
    fn AXValueCreate(the_type: u32, value_ptr: *const c_void) -> AXValueRef;
    fn AXValueGetValue(value: AXValueRef, the_type: u32, value_ptr: *mut c_void) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> CFArrayRef;
    fn CGWindowListCreateImage(
        screen_bounds: CGRect,
        list_option: u32,
        window_id: u32,
        image_option: u32,
    ) -> CGImageRef;
    fn CGImageGetWidth(image: CGImageRef) -> usize;
    fn CGImageGetHeight(image: CGImageRef) -> usize;
    fn CGImageRelease(image: CGImageRef);
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGColorSpaceRelease(space: CGColorSpaceRef);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGContextDrawImage(c: CGContextRef, rect: CGRect, image: CGImageRef);
    fn CGContextRelease(c: CGContextRef);
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventSourceCreate(state_id: i32) -> CGEventSourceRef;
    fn CGEventSourceSetLocalEventsSuppressionInterval(source: CGEventSourceRef, seconds: f64);
    fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGDisplayCreateImageForRect(display: u32, rect: CGRect) -> CGImageRef;
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGEventPostToPid(pid: i32, event: CGEventRef);
    fn CGMainDisplayID() -> u32;
    fn CGGetActiveDisplayList(max_displays: u32, active_displays: *mut u32, display_count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
}

const kCFStringEncodingUTF8: u32 = 0x0800_0100;
const kCFNumberSInt64Type: i32 = 4;
const kCFNumberFloat64Type: i32 = 6;
const kAXValueCGPointType: u32 = 1;
const kAXValueCGSizeType: u32 = 2;

const CG_RECT_NULL: CGRect = CGRect {
    origin: CGPoint {
        x: f64::INFINITY,
        y: f64::INFINITY,
    },
    size: CGSize {
        width: 0.0,
        height: 0.0,
    },
};

struct CfGuard(CFTypeRef);
impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_str(s: &str) -> Option<CfGuard> {
    let c = std::ffi::CString::new(s).ok()?;
    let r = unsafe { CFStringCreateWithCString(kCFAllocatorDefault, c.as_ptr(), kCFStringEncodingUTF8) };
    if r.is_null() {
        None
    } else {
        Some(CfGuard(r))
    }
}

fn cf_to_string(r: CFTypeRef) -> Option<String> {
    if r.is_null() {
        return None;
    }
    if unsafe { CFGetTypeID(r) != CFStringGetTypeID() } {
        return None;
    }
    let len = unsafe { CFStringGetLength(r) };
    let cap = ((len.max(0) as usize) * 4 + 64).max(256);
    let mut buf = vec![0i8; cap];
    let ok = unsafe { CFStringGetCString(r, buf.as_mut_ptr(), buf.len() as isize, kCFStringEncodingUTF8) };
    if ok == 0 {
        return None;
    }
    let s = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
    Some(s)
}

fn dict_str(dict: CFDictionaryRef, key: &str) -> Option<String> {
    let k = cf_str(key)?;
    let v = unsafe { CFDictionaryGetValue(dict, k.0) };
    cf_to_string(v)
}

fn dict_i64(dict: CFDictionaryRef, key: &str) -> Option<i64> {
    let k = cf_str(key)?;
    let v = unsafe { CFDictionaryGetValue(dict, k.0) };
    if v.is_null() {
        return None;
    }
    let mut out = 0i64;
    let ok = unsafe { CFNumberGetValue(v, kCFNumberSInt64Type, (&mut out as *mut i64).cast()) };
    if ok != 0 { Some(out) } else { None }
}

fn dict_f64(dict: CFDictionaryRef, key: &str) -> Option<f64> {
    let k = cf_str(key)?;
    let v = unsafe { CFDictionaryGetValue(dict, k.0) };
    if v.is_null() {
        return None;
    }
    let mut out = 0f64;
    let ok = unsafe { CFNumberGetValue(v, kCFNumberFloat64Type, (&mut out as *mut f64).cast()) };
    if ok != 0 { Some(out) } else { None }
}

fn dict_bounds(dict: CFDictionaryRef) -> Option<Rect> {
    let k = cf_str("kCGWindowBounds")?;
    let bdict = unsafe { CFDictionaryGetValue(dict, k.0) };
    if bdict.is_null() {
        return None;
    }
    let x = dict_f64(bdict, "X")?;
    let y = dict_f64(bdict, "Y")?;
    let width = dict_f64(bdict, "Width")?;
    let height = dict_f64(bdict, "Height")?;
    Some(Rect { x, y, width, height })
}

fn ensure_ax_permission() -> Result<(), DesktopError> {
    if unsafe { AXIsProcessTrusted() } == 0 {
        return Err(DesktopError::perm_denied(
            "macOS Accessibility permission is required. Enable Waystone in System Settings -> Privacy & Security -> Accessibility.",
        ));
    }
    Ok(())
}

fn raw_windows() -> Vec<WindowInfo> {
    // kCGWindowListOptionOnScreenOnly (1) | kCGWindowListExcludeDesktopElements (16) = 17
    let arr = unsafe { CGWindowListCopyWindowInfo(17, 0) };
    if arr.is_null() {
        return Vec::new();
    }
    let _guard = CfGuard(arr);
    let count = unsafe { CFArrayGetCount(arr) };
    let mut out = Vec::new();
    for i in 0..count {
        let dict = unsafe { CFArrayGetValueAtIndex(arr, i) };
        if dict.is_null() {
            continue;
        }
        let layer = dict_i64(dict, "kCGWindowLayer").unwrap_or(0);
        if layer != 0 {
            continue;
        }
        let pid = dict_i64(dict, "kCGWindowOwnerPID").unwrap_or(0) as u32;
        let wid = dict_i64(dict, "kCGWindowNumber").unwrap_or(0);
        let owner = dict_str(dict, "kCGWindowOwnerName").unwrap_or_default();
        let title = dict_str(dict, "kCGWindowName").unwrap_or_default();
        let bounds = dict_bounds(dict).unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        });
        if pid == 0 || wid == 0 || !bounds.is_non_empty() {
            continue;
        }
        out.push(WindowInfo {
            window_id: wid,
            pid,
            title: if title.is_empty() { owner.clone() } else { title },
            class_name: owner,
            bounds,
            is_focused: out.is_empty(),
            is_minimized: false,
            is_maximized: false,
            is_popup: false,
            is_elevated: false,
            display_id: None,
            scale_factor: None,
        });
    }
    if let Ok(layout) = list_displays() {
        for w in &mut out {
            let (cx, cy) = w.bounds.center();
            if let Some(d) = layout.displays.iter().find(|d| {
                cx >= d.bounds.x
                    && cy >= d.bounds.y
                    && cx < d.bounds.x + d.bounds.width
                    && cy < d.bounds.y + d.bounds.height
            }) {
                w.display_id = Some(d.id.clone());
                w.scale_factor = Some(d.scale_factor);
            }
        }
    }
    out
}

pub fn list_displays() -> Result<DisplayLayout, DesktopError> {
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    let err = unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &mut count) };
    if err != 0 || count == 0 {
        return Err(DesktopError::state_unavailable("CGGetActiveDisplayList failed"));
    }
    let main_id = unsafe { CGMainDisplayID() };
    let mut displays: Vec<DisplayInfo> = ids[..(count as usize).min(32)]
        .iter()
        .map(|&did| {
            let r = unsafe { CGDisplayBounds(did) };
            let bounds = Rect {
                x: r.origin.x,
                y: r.origin.y,
                width: r.size.width,
                height: r.size.height,
            };
            DisplayInfo {
                id: String::new(),
                name: format!("Display {did}"),
                index: 0,
                is_primary: did == main_id,
                bounds,
                work_area: bounds,
                dpi_x: 72,
                dpi_y: 72,
                scale_factor: 1.0,
            }
        })
        .collect();
    displays.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.bounds.x.partial_cmp(&b.bounds.x).unwrap_or(std::cmp::Ordering::Equal))
    });
    for (i, d) in displays.iter_mut().enumerate() {
        d.index = i + 1;
        d.id = format!("display-{}", i + 1);
    }
    let min_x = displays.iter().map(|d| d.bounds.x).fold(f64::INFINITY, f64::min);
    let min_y = displays.iter().map(|d| d.bounds.y).fold(f64::INFINITY, f64::min);
    let max_x = displays.iter().map(|d| d.bounds.x + d.bounds.width).fold(f64::NEG_INFINITY, f64::max);
    let max_y = displays.iter().map(|d| d.bounds.y + d.bounds.height).fold(f64::NEG_INFINITY, f64::max);
    Ok(DisplayLayout {
        virtual_bounds: Rect {
            x: min_x,
            y: min_y,
            width: (max_x - min_x).max(0.0),
            height: (max_y - min_y).max(0.0),
        },
        displays,
    })
}

pub fn list_apps() -> Result<Vec<AppInfo>, DesktopError> {
    let wins = raw_windows();
    let mut map = std::collections::BTreeMap::<String, AppInfo>::new();
    for w in wins {
        let key = format!("{}:{}", w.class_name.to_ascii_lowercase(), w.pid);
        let entry = map.entry(key).or_insert_with(|| AppInfo {
            name: w.class_name.clone(),
            pid: w.pid,
            executable: w.class_name.clone(),
            window_count: 0,
            is_foreground: false,
            is_taskbar: false,
            is_elevated: false,
            bounds: None,
        });
        entry.window_count += 1;
        if w.is_focused {
            entry.is_foreground = true;
        }
    }
    Ok(map.into_values().collect())
}

pub fn list_windows(app: &str, display: Option<&str>) -> Result<Vec<WindowInfo>, DesktopError> {
    let q = app.trim().to_ascii_lowercase();
    let d_q = display.map(str::trim).filter(|s| !s.is_empty());
    let target_display_id = if let Some(d) = d_q {
        let layout = list_displays()?;
        let found = layout
            .displays
            .iter()
            .find(|disp| {
                if d.eq_ignore_ascii_case("primary") {
                    disp.is_primary
                } else {
                    disp.id.eq_ignore_ascii_case(d)
                        || disp.id.strip_prefix("display-") == Some(d)
                        || disp.name.eq_ignore_ascii_case(d)
                }
            })
            .ok_or_else(|| {
                DesktopError::invalid_args(format!(
                    "Unknown display `{d}`. Call `list_displays` to see active displays."
                ))
            })?;
        Some(found.id.clone())
    } else {
        None
    };
    let mut wins: Vec<WindowInfo> = raw_windows()
        .into_iter()
        .filter(|w| {
            w.class_name.to_ascii_lowercase().contains(&q)
                || w.title.to_ascii_lowercase().contains(&q)
                || w.pid.to_string() == q
        })
        .collect();
    if wins.is_empty() {
        return Err(DesktopError::app_not_found(format!(
            "No visible windows found for `{app}`"
        )));
    }
    if let Some(ref did) = target_display_id {
        wins.retain(|w| w.display_id.as_deref() == Some(did.as_str()));
    }
    Ok(wins)
}

fn ax_copy(el: AXUIElementRef, attr: &str) -> Option<CfGuard> {
    let k = cf_str(attr)?;
    let mut val: CFTypeRef = ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, k.0, &mut val) };
    if err == 0 && !val.is_null() {
        Some(CfGuard(val))
    } else {
        None
    }
}

fn ax_rect(el: AXUIElementRef) -> Option<Rect> {
    let pos_g = ax_copy(el, "AXPosition")?;
    let size_g = ax_copy(el, "AXSize")?;
    let mut pt = CGPoint::default();
    let mut sz = CGSize::default();
    let ok1 = unsafe { AXValueGetValue(pos_g.0, kAXValueCGPointType, (&mut pt as *mut CGPoint).cast()) };
    let ok2 = unsafe { AXValueGetValue(size_g.0, kAXValueCGSizeType, (&mut sz as *mut CGSize).cast()) };
    if ok1 != 0 && ok2 != 0 && sz.width > 0.0 && sz.height > 0.0 {
        Some(Rect {
            x: pt.x,
            y: pt.y,
            width: sz.width,
            height: sz.height,
        })
    } else {
        None
    }
}

const kCGEventSourceStatePrivate: i32 = -1;
const kCGMouseEventClickState: u32 = 1;
const kCGEventSourceUserData: u32 = 42;
const kCGEventTargetUnixProcessID: u32 = 91;
const kCGMouseEventWindowUnderMousePointer: u32 = 92;

fn private_event_source() -> Option<CfGuard> {
    let src = unsafe { CGEventSourceCreate(kCGEventSourceStatePrivate) };
    if src.is_null() {
        None
    } else {
        unsafe { CGEventSourceSetLocalEventsSuppressionInterval(src, 0.0) };
        Some(CfGuard(src))
    }
}

fn post_cg_event(
    ev: CGEventRef,
    use_global: bool,
    pid: u32,
    window_id: Option<i64>,
    click_state: Option<i64>,
) {
    if ev.is_null() {
        return;
    }
    unsafe {
        CGEventSetIntegerValueField(ev, kCGEventSourceUserData, EVENT_TAG as i64);
        if let Some(cs) = click_state {
            CGEventSetIntegerValueField(ev, kCGMouseEventClickState, cs);
        }
        if use_global {
            CGEventPost(0, ev);
        } else {
            CGEventSetIntegerValueField(ev, kCGEventTargetUnixProcessID, pid as i64);
            if let Some(wid) = window_id {
                CGEventSetIntegerValueField(ev, kCGMouseEventWindowUnderMousePointer, wid);
            }
            CGEventPostToPid(pid as i32, ev);
        }
    }
}

fn modifiers_to_cg_flags(mods: &[Modifier]) -> u64 {
    let mut flags = 0u64;
    for m in mods {
        flags |= match m {
            Modifier::Shift => 1 << 17,
            Modifier::Ctrl => 1 << 18,
            Modifier::Alt => 1 << 19,
            Modifier::Super => 1 << 20,
        };
    }
    flags
}

fn ax_actions(el: AXUIElementRef) -> Vec<String> {
    let mut arr: CFArrayRef = ptr::null();
    if unsafe { AXUIElementCopyActionNames(el, &mut arr) } != 0 || arr.is_null() {
        return Vec::new();
    }
    let _g = CfGuard(arr);
    let n = unsafe { CFArrayGetCount(arr) };
    let mut out = Vec::new();
    for i in 0..n {
        let item = unsafe { CFArrayGetValueAtIndex(arr, i) };
        if let Some(s) = cf_to_string(item) {
            let norm = match s.as_str() {
                "AXPress" => "press".to_string(),
                "AXShowMenu" => "show_menu".to_string(),
                "AXIncrement" => "increment".to_string(),
                "AXDecrement" => "decrement".to_string(),
                "AXConfirm" => "confirm".to_string(),
                other => other.trim_start_matches("AX").to_ascii_lowercase(),
            };
            if !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn walk_ax(
    el: AXUIElementRef,
    win_id: i64,
    win_bounds: Rect,
    depth: usize,
    max_depth: usize,
    max_nodes: usize,
    limit: TextLimit,
    interactive_only: bool,
    parent_name: &str,
    under_password: bool,
    path: &[i32],
    id_counts: &mut HashMap<String, usize>,
    elements: &mut Vec<ElementRecord>,
    lines: &mut Vec<String>,
) {
    if depth > max_depth || elements.len() >= max_nodes {
        return;
    }
    let role = ax_copy(el, "AXRole")
        .and_then(|g| cf_to_string(g.0))
        .unwrap_or_else(|| "AXElement".into());
    let is_pw = under_password || role == "AXSecureTextField";
    let name = if is_pw {
        String::new()
    } else {
        ax_copy(el, "AXTitle")
            .or_else(|| ax_copy(el, "AXDescription"))
            .and_then(|g| cf_to_string(g.0))
            .map(|s| limit_text(&redact_secrets_in_text(&s), limit))
            .unwrap_or_default()
    };
    let value = if is_pw {
        Some("[REDACTED]".into())
    } else {
        ax_copy(el, "AXValue")
            .and_then(|g| cf_to_string(g.0))
            .filter(|s| !s.is_empty())
            .map(|s| limit_text(&redact_secrets_in_text(&s), limit))
    };
    let bounds = ax_rect(el);
    let actions = if is_pw { Vec::new() } else { ax_actions(el) };
    let prune = !is_pw
        && depth > 0
        && (is_prunable_wrapper(&role, &name, value.as_deref(), &actions, false)
            || is_redundant_child_text(&role, &name, value.as_deref(), &actions, false, parent_name)
            || (interactive_only
                && !is_interactive_or_stateful(&role, &actions, value.as_deref(), false)));
    let next_parent = if !name.is_empty() {
        name.clone()
    } else {
        parent_name.to_string()
    };

    let child_depth = if prune {
        depth
    } else {
        let idx = elements.len() + 1;
        let digest = name_digest(&name);
        let base_key = format!("{role}\0{digest}");
        let occ = {
            let e = id_counts.entry(base_key).or_insert(0);
            *e += 1;
            *e
        };
        let eid = compute_logical_element_id(&role, "", &digest, occ);
        let rec = ElementRecord {
            index: idx,
            element_id: eid,
            runtime_id: path.to_vec(),
            automation_id: String::new(),
            name: name.clone(),
            name_digest: digest,
            role,
            class_name: String::new(),
            value,
            is_enabled: true,
            is_focused: false,
            is_password: is_pw,
            toggle_state: None,
            expand_state: None,
            is_selected: None,
            is_read_only: None,
            is_offscreen: false,
            native_hwnd: 0,
            window_hwnd: win_id,
            bounds,
            actions,
        };
        lines.push(format_element_line(depth, &rec, win_bounds));
        elements.push(rec);
        depth + 1
    };

    if !is_pw {
        if let Some(children) = ax_copy(el, "AXChildren") {
            let count = unsafe { CFArrayGetCount(children.0) };
            for i in 0..count {
                if elements.len() >= max_nodes {
                    break;
                }
                let child = unsafe { CFArrayGetValueAtIndex(children.0, i) };
                if !child.is_null() {
                    let mut next_path = path.to_vec();
                    next_path.push(i as i32);
                    walk_ax(
                        child,
                        win_id,
                        win_bounds,
                        child_depth,
                        max_depth,
                        max_nodes,
                        limit,
                        interactive_only,
                        &next_parent,
                        false,
                        &next_path,
                        id_counts,
                        elements,
                        lines,
                    );
                }
            }
        }
    }
}

fn find_live_ax_element(pid: u32, path: &[i32]) -> Result<CfGuard, DesktopError> {
    let app_el = unsafe { AXUIElementCreateApplication(pid as i32) };
    if app_el.is_null() {
        return Err(DesktopError::state_unavailable("AXUIElementCreateApplication returned null"));
    }
    let _app_g = CfGuard(app_el);
    let Some(mut cur) = ax_copy(app_el, "AXFocusedWindow").or_else(|| ax_copy(app_el, "AXMainWindow")) else {
        return Err(DesktopError::stale("No focused or main AX window available"));
    };
    for &idx in path {
        let Some(children) = ax_copy(cur.0, "AXChildren") else {
            return Err(DesktopError::stale("AX element path no longer exists (call get_app_state)"));
        };
        let count = unsafe { CFArrayGetCount(children.0) };
        if idx < 0 || (idx as isize) >= count {
            return Err(DesktopError::stale("AX element child index out of range (call get_app_state)"));
        }
        let child = unsafe { CFArrayGetValueAtIndex(children.0, idx as isize) };
        if child.is_null() {
            return Err(DesktopError::stale("AX child element is null"));
        }
        unsafe { CFRetain(child) };
        cur = CfGuard(child);
    }
    Ok(cur)
}

fn live_window_title_for_id(window_id: i64) -> String {
    raw_windows()
        .into_iter()
        .find(|w| w.window_id == window_id)
        .map(|w| w.title)
        .unwrap_or_default()
}

fn check_sensitive_mac(
    app_name: &str,
    window_title: &str,
    cfg: &DesktopConfig,
    is_capture: bool,
) -> Result<(), DesktopError> {
    if !cfg.safety_mode.is_active() {
        return Ok(());
    }
    if safety::is_sensitive_app_denylist(app_name, window_title, &cfg.sensitive_app_denylist) {
        let kind = if is_capture { "Capture" } else { "Input" };
        return Err(DesktopError::perm_denied(format!(
            "[SafetyGate] {kind} blocked for sensitive credential/security application."
        )));
    }
    Ok(())
}

pub fn check_window_alive(_app: &str, window_id: i64) -> Result<(), DesktopError> {
    if raw_windows().into_iter().any(|w| w.window_id == window_id) {
        Ok(())
    } else {
        Err(DesktopError::stale(format!(
            "Window ID {window_id} is no longer open"
        )))
    }
}

fn cg_image_to_bgra(img: CGImageRef, mask_rects: &[Rect]) -> Result<(Vec<u8>, u32, u32), String> {
    if img.is_null() {
        return Err("CGImageRef is null".into());
    }
    let w = unsafe { CGImageGetWidth(img) } as u32;
    let h = unsafe { CGImageGetHeight(img) } as u32;
    if w < 24 || h < 24 {
        unsafe { CGImageRelease(img) };
        return Err(format!("Captured image too small ({w}x{h})"));
    }
    let bpr = (w as usize)
        .checked_mul(4)
        .ok_or_else(|| {
            unsafe { CGImageRelease(img) };
            format!("Captured image width overflow ({w})")
        })?;
    let total_bytes = bpr.checked_mul(h as usize).ok_or_else(|| {
        unsafe { CGImageRelease(img) };
        format!("Captured image dimensions overflow ({w}x{h})")
    })?;
    let cs = unsafe { CGColorSpaceCreateDeviceRGB() };
    if cs.is_null() {
        unsafe { CGImageRelease(img) };
        return Err("CGColorSpaceCreateDeviceRGB returned null".into());
    }
    let mut bgra = vec![0u8; total_bytes];
    let ctx = unsafe {
        CGBitmapContextCreate(
            bgra.as_mut_ptr().cast(),
            w as usize,
            h as usize,
            8,
            bpr,
            cs,
            8194,
        )
    };
    if ctx.is_null() {
        unsafe {
            CGColorSpaceRelease(cs);
            CGImageRelease(img);
        }
        return Err("CGBitmapContextCreate returned null".into());
    }
    let draw_rect = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: w as f64,
            height: h as f64,
        },
    };
    unsafe {
        CGContextDrawImage(ctx, draw_rect, img);
        CGContextRelease(ctx);
        CGColorSpaceRelease(cs);
        CGImageRelease(img);
    }
    if !mask_rects.is_empty() {
        crate::image_enc::mask_password_rects(&mut bgra, w, h, mask_rects);
    }
    Ok((bgra, w, h))
}

fn cg_image_to_encoded(
    img: CGImageRef,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
    mask_rects: &[Rect],
) -> Result<(String, ImageMeta), String> {
    let (bgra, w, h) = cg_image_to_bgra(img, mask_rects)?;
    capture_to_encoded_image(bgra, w, h, max_edge, format, max_bytes, region)
        .map_err(|e| e.to_string())
}

fn capture_mac_window_raw(
    wid: u32,
    win_bounds: Rect,
    mask_rects_window_pts: &[Rect],
) -> Result<(Vec<u8>, u32, u32), String> {
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        return Err("macOS Screen Recording permission is not granted.".into());
    }
    let img = unsafe { CGWindowListCreateImage(CG_RECT_NULL, 8, wid, 1) };
    if img.is_null() {
        return Err("CGWindowListCreateImage returned null".into());
    }
    let img_w = unsafe { CGImageGetWidth(img) } as f64;
    let img_h = unsafe { CGImageGetHeight(img) } as f64;
    let sx = if win_bounds.width > 0.0 {
        img_w / win_bounds.width
    } else {
        1.0
    };
    let sy = if win_bounds.height > 0.0 {
        img_h / win_bounds.height
    } else {
        1.0
    };
    let scaled_masks: Vec<Rect> = mask_rects_window_pts
        .iter()
        .map(|r| Rect {
            x: r.x * sx,
            y: r.y * sy,
            width: r.width * sx,
            height: r.height * sy,
        })
        .collect();
    cg_image_to_bgra(img, &scaled_masks)
}

fn capture_mac_window(
    wid: u32,
    win_bounds: Rect,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
    mask_rects_window_pts: &[Rect],
) -> Result<(String, ImageMeta), String> {
    let (bgra, w, h) = capture_mac_window_raw(wid, win_bounds, mask_rects_window_pts)?;
    capture_to_encoded_image(bgra, w, h, max_edge, format, max_bytes, region)
        .map_err(|e| e.to_string())
}

pub fn get_app_state(
    params: &GetStateParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<AppSnapshot, DesktopError> {
    let win = if let Some(wid) = params.window_id {
        raw_windows()
            .into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| DesktopError::stale(format!("Window ID {wid} not found")))?
    } else {
        list_windows(&params.app, None)?.into_iter().next().unwrap()
    };
    check_sensitive_mac(&win.class_name, &win.title, cfg, true)?;

    let mut elements = Vec::new();
    let mut lines = Vec::new();
    let mut notes = Vec::new();

    if params.include_ax {
        ensure_ax_permission()?;
        let app_el = unsafe { AXUIElementCreateApplication(win.pid as i32) };
        if !app_el.is_null() {
            let _g = CfGuard(app_el);
            if let Some(focused_win) = ax_copy(app_el, "AXFocusedWindow")
                .or_else(|| ax_copy(app_el, "AXMainWindow"))
            {
                let mut id_counts = HashMap::new();
                walk_ax(
                    focused_win.0,
                    win.window_id,
                    win.bounds,
                    0,
                    params.max_tree_depth,
                    params.max_tree_nodes,
                    params.text_limit,
                    params.interactive_only,
                    "",
                    false,
                    &[],
                    &mut id_counts,
                    &mut elements,
                    &mut lines,
                );
            }
        }
    }

    let prev_cached = session.get_by_window_id(win.window_id);
    let password_masks: Vec<Rect> = if cfg.safety_mode.is_active() {
        let src_els: &[ElementRecord] = if !elements.is_empty() {
            &elements
        } else if let Some(ref prev) = prev_cached {
            &prev.elements
        } else {
            &[]
        };
        src_els
            .iter()
            .filter(|e| e.is_password)
            .filter_map(|e| e.bounds)
            .map(|b| Rect {
                x: b.x - win.bounds.x,
                y: b.y - win.bounds.y,
                width: b.width,
                height: b.height,
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut image_meta = None;
    let mut screenshot_base64 = None;
    let mut ocr_added = false;
    if params.include_screenshot || params.include_ocr {
        match capture_mac_window_raw(win.window_id as u32, win.bounds, &password_masks) {
            Ok((bgra, img_w, img_h)) => {
                if params.include_ocr {
                    let mut rgba = bgra.clone();
                    crate::image_enc::bgra_to_rgba_in_place(&mut rgba);
                    let ocr_recs = crate::ocr::recognize_text_from_rgba(
                        &rgba,
                        img_w,
                        img_h,
                        win.bounds,
                        win.window_id,
                        elements.len() + 1,
                    );
                    if !ocr_recs.is_empty() {
                        ocr_added = true;
                        for rec in ocr_recs {
                            lines.push(format_element_line(1, &rec, win.bounds));
                            elements.push(rec);
                        }
                    }
                }
                if params.include_screenshot {
                    match capture_to_encoded_image(
                        bgra,
                        img_w,
                        img_h,
                        params.max_image_edge,
                        params.image_format,
                        params.max_image_bytes,
                        params.region,
                    ) {
                        Ok((b64, meta)) => {
                            screenshot_base64 = Some(b64);
                            image_meta = Some(meta);
                        }
                        Err(e) => notes.push(e.to_string()),
                    }
                }
            }
            Err(e) => notes.push(e),
        }
    }

    let tree_text = lines.join("\n");
    let tree_hash = hash_tree_text(&tree_text);
    let ax_delta_summary = if params.include_ax {
        if let Some(req_h) = params.since_tree_hash {
            if req_h == tree_hash {
                Some("no structural changes".into())
            } else if let Some(prev) = prev_cached
                .as_ref()
                .filter(|c| c.ax_valid && c.tree_hash == req_h)
            {
                Some(compute_ax_delta_summary(&prev.elements, &elements))
            } else {
                Some(format!(
                    "tree changed from since_tree_hash={req_h:016x} (current={tree_hash:016x}; baseline not in cache)"
                ))
            }
        } else {
            prev_cached
                .as_ref()
                .filter(|c| c.ax_valid && !c.elements.is_empty())
                .map(|prev| compute_ax_delta_summary(&prev.elements, &elements))
        }
    } else {
        None
    };
    let ax_matches = params
        .since_tree_hash
        .is_some_and(|h| params.include_ax && h == tree_hash);
    let img_matches = match (params.since_image_hash.as_deref(), image_meta.as_ref()) {
        (Some(sh), Some(im)) => !sh.is_empty() && sh == im.image_hash,
        (None, None) => true,
        (None, Some(_)) => !params.include_screenshot,
        _ => false,
    };
    let unchanged = params.only_if_changed
        && ((params.since_tree_hash.is_some() && ax_matches && img_matches)
            || (params.since_tree_hash.is_none()
                && params.since_image_hash.is_some()
                && img_matches));

    let image_meta_arc = image_meta.clone().map(Arc::new);
    if params.include_ax || ocr_added {
        session.put_ax_snapshot(CachedAppState {
            app_key: SessionStore::normalize_key(&params.app),
            app_name: win.class_name.clone(),
            pid: win.pid,
            window_id: win.window_id,
            window_bounds: win.bounds,
            image_meta: image_meta_arc,
            elements: Arc::new(elements.clone()),
            tree_hash,
            ax_valid: true,
            process_start_time: None,
            last_unverified_action_sig: prev_cached.and_then(|c| c.last_unverified_action_sig),
            updated_at: Instant::now(),
        });
    } else if !session.update_screenshot_only(
        &params.app,
        win.window_id,
        win.bounds,
        image_meta_arc.clone(),
    ) {
        session.put(CachedAppState {
            app_key: SessionStore::normalize_key(&params.app),
            app_name: win.class_name.clone(),
            pid: win.pid,
            window_id: win.window_id,
            window_bounds: win.bounds,
            image_meta: image_meta_arc,
            elements: Arc::new(Vec::new()),
            tree_hash: 0,
            ax_valid: false,
            process_start_time: None,
            last_unverified_action_sig: None,
            updated_at: Instant::now(),
        });
    }

    if unchanged {
        return Ok(AppSnapshot {
            app_name: win.class_name.clone(),
            pid: win.pid,
            window: win,
            focused_summary: None,
            selected_text: None,
            tree_text: String::new(),
            elements: Vec::new(),
            image_meta: None,
            screenshot_base64: None,
            ax_included: false,
            tree_hash,
            unchanged: true,
            ax_delta_summary,
            truncated: false,
            truncated_by_nodes: false,
            truncated_by_depth: false,
            visited_nodes: 0,
            note: Some("State unchanged since provided hash.".into()),
            captured_at: Instant::now(),
            cursor_pos: None,
            cursor_shape: None,
            caret_rect: None,
            diff_only_rendered: false,
            delimit_untrusted: cfg.delimit_untrusted_content,
        });
    }

    let visited_nodes = elements.len();
    Ok(AppSnapshot {
        app_name: win.class_name.clone(),
        pid: win.pid,
        window: win,
        focused_summary: None,
        selected_text: None,
        tree_text,
        elements,
        image_meta,
        screenshot_base64,
        ax_included: params.include_ax || ocr_added,
        tree_hash,
        unchanged: false,
        ax_delta_summary,
        truncated: false,
        truncated_by_nodes: false,
        truncated_by_depth: false,
        visited_nodes,
        note: if notes.is_empty() {
            None
        } else {
            Some(notes.join(" "))
        },
        captured_at: Instant::now(),
        cursor_pos: None,
        cursor_shape: None,
        caret_rect: None,
        diff_only_rendered: false,
        delimit_untrusted: cfg.delimit_untrusted_content,
    })
}

pub fn query_elements(
    params: &QueryParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<QueryResult, DesktopError> {
    let snap = get_app_state(
        &GetStateParams {
            app: params.app.clone(),
            window_id: params.window_id,
            include_ax: true,
            include_screenshot: false,
            text_limit: TextLimit::Default500,
            max_tree_nodes: 2500,
            max_tree_depth: 64,
            max_image_edge: 1280,
            image_format: ImageFormat::Jpeg,
            max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
            region: None,
            region_spec: None,
            since_tree_hash: None,
            since_image_hash: None,
            only_if_changed: false,
            private_window_only: false,
            interactive_only: false,
            include_ocr: false,
            diff_crop: false,
            som_overlay: false,
            diff_only: false,
        },
        cfg,
        session,
    )?;
    let visited = snap.elements.len();
    let matches = crate::backend::common::filter_query_elements(&snap.elements, params);
    let truncated = params.limit > 0 && matches.len() >= params.limit;
    Ok(QueryResult {
        app_name: snap.app_name,
        pid: snap.pid,
        window_id: snap.window.window_id,
        window_bounds: snap.window.bounds,
        matches,
        visited_nodes: visited,
        truncated,
    })
}

fn lookup_cached_mac_element<'a>(
    cached: &'a CachedAppState,
    element_index: Option<usize>,
    element_id: Option<&str>,
) -> Result<&'a ElementRecord, DesktopError> {
    if let Some(eid) = element_id.filter(|s| !s.trim().is_empty()) {
        if let Some(rec) = cached.elements.iter().find(|e| e.element_id == eid) {
            return Ok(rec);
        }
        if element_index.is_none() {
            return Err(DesktopError::stale(format!(
                "Element ID `{eid}` not found in cached state (call `get_app_state`)"
            )));
        }
    }
    let idx = element_index.ok_or_else(|| {
        DesktopError::invalid_args("Provide `element_index` or `element_id`")
    })?;
    if idx == 0 || idx > cached.elements.len() {
        return Err(DesktopError::invalid_index(format!(
            "Element index {idx} is out of range (1..={})",
            cached.elements.len()
        )));
    }
    Ok(&cached.elements[idx - 1])
}

fn resolve_cached_mac(
    session: &SessionStore,
    app: &str,
    window_id: Option<i64>,
) -> Result<CachedAppState, DesktopError> {
    window_id
        .and_then(|wid| session.get_by_window_id(wid))
        .or_else(|| session.get(app))
        .ok_or_else(|| DesktopError::stale("Call `get_app_state` first on macOS."))
}

pub fn click(
    params: &ClickParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let cached = resolve_cached_mac(session, &params.app, params.window_id)?;
    let live_title = live_window_title_for_id(cached.window_id);
    check_sensitive_mac(&cached.app_name, &live_title, cfg, false)?;

    let mut target_rec: Option<&ElementRecord> = None;
    let (sx, sy) = if params.element_index.is_some() || params.element_id.is_some() {
        let rec = lookup_cached_mac_element(
            &cached,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        if cfg.safety_gate {
            safety::check_target_element(&rec.role, &rec.name, &live_title, params.confirm)?;
        }
        target_rec = Some(rec);
        rec.bounds
            .map(|b| b.center())
            .ok_or_else(|| DesktopError::state_unavailable("Element has no bounds"))?
    } else if let (Some(x), Some(y)) = (params.x, params.y) {
        let (rx, ry) = resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            cached.window_bounds,
            cached.image_meta.as_deref(),
        )?;
        let do_patch_verify = params.verify_patch.unwrap_or(cfg.verify_visual_patch);
        if do_patch_verify {
            if let Some(ref im) = cached.image_meta {
                if im.patch_grid.len() == 256 {
                    if let Ok((_, live_im)) = capture_mac_window(
                        cached.window_id as u32,
                        cached.window_bounds,
                        im.width.max(im.height),
                        ImageFormat::Jpeg,
                        DEFAULT_MAX_IMAGE_BYTES,
                        None,
                        &[],
                    ) {
                        if live_im.patch_grid.len() == 256 {
                            let nx = ((rx - cached.window_bounds.x) / cached.window_bounds.width.max(1.0)).clamp(0.0, 0.9999);
                            let ny = ((ry - cached.window_bounds.y) / cached.window_bounds.height.max(1.0)).clamp(0.0, 0.9999);
                            let col = ((nx * 16.0) as usize).min(15);
                            let row = ((ny * 16.0) as usize).min(15);
                            let idx = row * 16 + col;
                            if !crate::image_enc::patch_cell_matches(&im.patch_grid, nx, ny, live_im.patch_grid[idx], 36) {
                                return Err(DesktopError::stale(
                                    "Visual patch at click coordinates changed since screenshot; re-observe with `get_app_state`.",
                                ));
                            }
                        }
                    }
                }
            }
        }
        (rx, ry)
    } else {
        return Err(DesktopError::invalid_args(
            "Provide `element_index`/`element_id` or `x` and `y`",
        ));
    };

    if params.click_method == "global" && !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "click_method `global` requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }

    let mod_flags = modifiers_to_cg_flags(&params.modifiers);
    let _src = private_event_source();
    let src_ref = _src.as_ref().map(|g| g.0).unwrap_or(ptr::null());
    let pt = CGPoint { x: sx, y: sy };
    let (down_t, up_t, btn) = match params.mouse_button.as_str() {
        "left" => (1u32, 2u32, 0u32),
        "right" => (3u32, 4u32, 1u32),
        "middle" => (25u32, 26u32, 2u32),
        other => {
            return Err(DesktopError::invalid_args(format!(
                "`mouse_button` must be `left`, `right`, or `middle` (got `{other}`)"
            )));
        }
    };
    let use_global = params.click_method == "global";
    let wid_opt = Some(cached.window_id);
    for click_idx in 1..=params.click_count.max(1) {
        let ev_d = unsafe { CGEventCreateMouseEvent(src_ref, down_t, pt, btn) };
        if !ev_d.is_null() {
            let _g = CfGuard(ev_d);
            if mod_flags != 0 {
                unsafe { CGEventSetFlags(ev_d, mod_flags) };
            }
            post_cg_event(ev_d, use_global, cached.pid, wid_opt, Some(click_idx as i64));
        }
        let ev_u = unsafe { CGEventCreateMouseEvent(src_ref, up_t, pt, btn) };
        if !ev_u.is_null() {
            let _g = CfGuard(ev_u);
            if mod_flags != 0 {
                unsafe { CGEventSetFlags(ev_u, mod_flags) };
            }
            post_cg_event(ev_u, use_global, cached.pid, wid_opt, Some(click_idx as i64));
        }
    }
    let _ = target_rec;
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: if use_global { "global".into() } else { "app_post".into() },
        message: format!("Clicked ({sx:.0}, {sy:.0}) on macOS."),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn hover(
    params: &HoverParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let cached = resolve_cached_mac(session, &params.app, params.window_id)?;
    let (sx, sy) = if params.element_index.is_some() || params.element_id.is_some() {
        let rec = lookup_cached_mac_element(
            &cached,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        rec.bounds
            .map(|b| b.center())
            .ok_or_else(|| DesktopError::state_unavailable("Element has no bounds"))?
    } else if let (Some(x), Some(y)) = (params.x, params.y) {
        resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            cached.window_bounds,
            cached.image_meta.as_deref(),
        )?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide `element_index`/`element_id` or `x` and `y`",
        ));
    };

    let hover_method = params.hover_method.trim().to_ascii_lowercase();
    if !matches!(hover_method.as_str(), "auto" | "app_post" | "global") {
        return Err(DesktopError::invalid_args(format!(
            "`hover_method` must be `auto`, `app_post`, or `global` (got `{}`)",
            params.hover_method
        )));
    }
    if hover_method == "global" && !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "hover_method `global` requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }
    let use_global = hover_method == "global" || (hover_method == "auto" && cfg.allow_global_input);
    let _src = private_event_source();
    let src_ref = _src.as_ref().map(|g| g.0).unwrap_or(ptr::null());
    let ev = unsafe { CGEventCreateMouseEvent(src_ref, 5, CGPoint { x: sx, y: sy }, 0) };
    if !ev.is_null() {
        let _g = CfGuard(ev);
        post_cg_event(ev, use_global, cached.pid, Some(cached.window_id), None);
    }
    if params.dwell_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(params.dwell_ms.min(5000)));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: if use_global { "global".into() } else { "app_post".into() },
        message: format!("Hovered pointer at ({sx:.0}, {sy:.0}) on macOS."),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn perform_secondary_action(
    params: &SecondaryActionParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let cached = resolve_cached_mac(session, &params.app, params.window_id)?;
    let live_title = live_window_title_for_id(cached.window_id);
    check_sensitive_mac(&cached.app_name, &live_title, cfg, false)?;
    let rec = lookup_cached_mac_element(
        &cached,
        params.element_index,
        params.element_id.as_deref(),
    )?;
    if cfg.safety_gate {
        safety::check_target_element(&rec.role, &rec.name, &live_title, params.confirm)?;
    }
    let el = find_live_ax_element(cached.pid, &rec.runtime_id)?;
    let act = params.action.trim().to_ascii_lowercase();
    match act.as_str() {
        "invoke" | "press" | "default_action" | "toggle" => {
            let act_name = cf_str("AXPress").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let err = unsafe { AXUIElementPerformAction(el.0, act_name.0) };
            if err != 0 {
                return Err(DesktopError::uncertain(format!(
                    "AXPress failed with AXError {err}"
                )));
            }
        }
        "increment" => {
            let act_name = cf_str("AXIncrement").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let err = unsafe { AXUIElementPerformAction(el.0, act_name.0) };
            if err != 0 {
                return Err(DesktopError::uncertain(format!("AXIncrement failed ({err})")));
            }
        }
        "decrement" => {
            let act_name = cf_str("AXDecrement").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let err = unsafe { AXUIElementPerformAction(el.0, act_name.0) };
            if err != 0 {
                return Err(DesktopError::uncertain(format!("AXDecrement failed ({err})")));
            }
        }
        "show_menu" => {
            let act_name = cf_str("AXShowMenu").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let err = unsafe { AXUIElementPerformAction(el.0, act_name.0) };
            if err != 0 {
                return Err(DesktopError::uncertain(format!("AXShowMenu failed ({err})")));
            }
        }
        "focus" => {
            let attr = cf_str("AXFocused").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let err = unsafe { AXUIElementSetAttributeValue(el.0, attr.0, kCFBooleanTrue) };
            if err != 0 {
                return Err(DesktopError::action_failed(format!("AXFocused failed ({err})")));
            }
        }
        "select" => {
            let attr = cf_str("AXSelected").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let err = unsafe { AXUIElementSetAttributeValue(el.0, attr.0, kCFBooleanTrue) };
            if err != 0 {
                return Err(DesktopError::uncertain(format!("AXSelected failed ({err})")));
            }
        }
        "expand" | "collapse" => {
            let attr = cf_str("AXExpanded").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let val = if act == "expand" {
                unsafe { kCFBooleanTrue }
            } else {
                unsafe { kCFBooleanFalse }
            };
            let err = unsafe { AXUIElementSetAttributeValue(el.0, attr.0, val) };
            if err != 0 {
                let press = cf_str("AXPress").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
                let err2 = unsafe { AXUIElementPerformAction(el.0, press.0) };
                if err2 != 0 {
                    return Err(DesktopError::uncertain(format!(
                        "AXExpanded ({err}) / AXPress ({err2}) failed"
                    )));
                }
            }
        }
        other => {
            return Err(DesktopError::invalid_args(format!(
                "Unsupported action `{other}` on macOS"
            )));
        }
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: format!("ax:{act}"),
        message: format!("Performed `{act}` on [{}] {}.", rec.index, rec.role),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn scroll(
    params: &ScrollParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let cached = resolve_cached_mac(session, &params.app, params.window_id)?;
    let (sx, sy) = if params.element_index.is_some() || params.element_id.is_some() {
        let rec = lookup_cached_mac_element(
            &cached,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        rec.bounds
            .map(|b| b.center())
            .unwrap_or_else(|| cached.window_bounds.center())
    } else if let (Some(x), Some(y)) = (params.x, params.y) {
        resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            cached.window_bounds,
            cached.image_meta.as_deref(),
        )?
    } else {
        cached.window_bounds.center()
    };
    let dir = params.direction.trim().to_ascii_lowercase();
    let amount = (params.pages * 6.0).round().clamp(1.0, 50.0) as i32;
    let (dy, dx) = match dir.as_str() {
        "up" => (amount, 0),
        "down" => (-amount, 0),
        "left" => (0, amount),
        "right" => (0, -amount),
        other => {
            return Err(DesktopError::invalid_args(format!(
                "`direction` must be up/down/left/right (got `{other}`)"
            )));
        }
    };
    let use_global = cfg.allow_global_input;
    let _src = private_event_source();
    let src_ref = _src.as_ref().map(|g| g.0).unwrap_or(ptr::null());
    if use_global {
        let mv = unsafe { CGEventCreateMouseEvent(src_ref, 5, CGPoint { x: sx, y: sy }, 0) };
        if !mv.is_null() {
            let _g = CfGuard(mv);
            post_cg_event(mv, true, cached.pid, Some(cached.window_id), None);
        }
    }
    // kCGScrollEventUnitLine = 1
    let ev = unsafe { CGEventCreateScrollWheelEvent2(src_ref, 1, 2, dy, dx, 0) };
    if ev.is_null() {
        return Err(DesktopError::action_failed("CGEventCreateScrollWheelEvent2 returned null"));
    }
    let _g = CfGuard(ev);
    post_cg_event(ev, use_global, cached.pid, Some(cached.window_id), None);
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: if use_global { "global_wheel".into() } else { "app_post_wheel".into() },
        message: format!("Scrolled `{dir}` ({amount} lines) at ({sx:.0}, {sy:.0}) on macOS."),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn drag(
    params: &DragParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    if !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "Drag on macOS requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }
    let cached = resolve_cached_mac(session, &params.app, params.window_id)?;
    let live_title = live_window_title_for_id(cached.window_id);
    check_sensitive_mac(&cached.app_name, &live_title, cfg, false)?;
    let (fx, fy) = if params.from_element_index.is_some() || params.from_element_id.is_some() {
        let rec = lookup_cached_mac_element(
            &cached,
            params.from_element_index,
            params.from_element_id.as_deref(),
        )?;
        rec.bounds
            .ok_or_else(|| DesktopError::state_unavailable("Source drag element has no bounds"))?
            .center()
    } else if let (Some(x), Some(y)) = (params.from_x, params.from_y) {
        resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            cached.window_bounds,
            cached.image_meta.as_deref(),
        )?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide source drag target (`from_element_id`/`from_element_index` or `from_x`/`from_y`)",
        ));
    };
    let (tx, ty) = if params.to_element_index.is_some() || params.to_element_id.is_some() {
        let rec = lookup_cached_mac_element(
            &cached,
            params.to_element_index,
            params.to_element_id.as_deref(),
        )?;
        rec.bounds
            .ok_or_else(|| DesktopError::state_unavailable("Destination drag element has no bounds"))?
            .center()
    } else if let (Some(x), Some(y)) = (params.to_x, params.to_y) {
        resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            cached.window_bounds,
            cached.image_meta.as_deref(),
        )?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide destination drag target (`to_element_id`/`to_element_index` or `to_x`/`to_y`)",
        ));
    };
    let (down_t, drag_t, up_t, btn) = match params.mouse_button.to_ascii_lowercase().as_str() {
        "right" => (3u32, 7u32, 4u32, 1u32),
        "middle" => (25u32, 27u32, 26u32, 2u32),
        _ => (1u32, 6u32, 2u32, 0u32),
    };
    let mod_flags = modifiers_to_cg_flags(&params.modifiers);
    let _src = private_event_source();
    let src_ref = _src.as_ref().map(|g| g.0).unwrap_or(ptr::null());
    let emit = |t: u32, x: f64, y: f64| {
        let ev = unsafe { CGEventCreateMouseEvent(src_ref, t, CGPoint { x, y }, btn) };
        if !ev.is_null() {
            let _g = CfGuard(ev);
            if mod_flags != 0 {
                unsafe { CGEventSetFlags(ev, mod_flags) };
            }
            post_cg_event(ev, true, cached.pid, Some(cached.window_id), None);
        }
    };
    emit(down_t, fx, fy);
    let steps = params.steps.clamp(1, 60);
    let total_ms = params.duration_ms.min(5000);
    let step_delay = (total_ms / steps as u64).max(1);
    for s in 1..=steps {
        let t = s as f64 / steps as f64;
        emit(drag_t, fx + (tx - fx) * t, fy + (ty - fy) * t);
        std::thread::sleep(std::time::Duration::from_millis(step_delay));
    }
    emit(up_t, tx, ty);
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "global".into(),
        message: "Drag delivered via global pointer path on macOS.".into(),
        window_id: cached.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn type_text(
    params: &TypeTextParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    if params.text.is_empty() {
        return Err(DesktopError::invalid_args(
            "`text` must not be empty; use `set_value` with \"\" to clear a field.",
        ));
    }
    ensure_ax_permission()?;
    let cached = resolve_cached_mac(session, &params.app, params.window_id)?;
    let live_title = live_window_title_for_id(cached.window_id);
    if cfg.safety_mode.is_active() {
        check_sensitive_mac(&cached.app_name, &live_title, cfg, false)?;
        let is_term = safety::is_terminal_context("", "", &cached.app_name);
        safety::check_type_text(&params.text, is_term, params.confirm)?;
    }
    if params.element_index.is_some() || params.element_id.is_some() {
        let rec = lookup_cached_mac_element(
            &cached,
            params.element_index,
            params.element_id.as_deref(),
        )?;
        if let Ok(el) = find_live_ax_element(cached.pid, &rec.runtime_id) {
            if let Some(attr) = cf_str("AXFocused") {
                unsafe { AXUIElementSetAttributeValue(el.0, attr.0, kCFBooleanTrue) };
            }
        }
    }
    let use_global = params.key_method == "global"
        || (params.key_method == "auto" && cfg.allow_global_input);
    if params.key_method == "global" && !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "key_method `global` requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }
    let _src = private_event_source();
    let src_ref = _src.as_ref().map(|g| g.0).unwrap_or(ptr::null());
    for chunk in crate::backend::common::chunk_utf16_no_surrogate_split(&params.text, 20) {
        let ev_d = unsafe { CGEventCreateKeyboardEvent(src_ref, 0, true) };
        if !ev_d.is_null() {
            let _g = CfGuard(ev_d);
            unsafe { CGEventKeyboardSetUnicodeString(ev_d, chunk.len(), chunk.as_ptr()) };
            post_cg_event(ev_d, use_global, cached.pid, Some(cached.window_id), None);
        }
        let ev_u = unsafe { CGEventCreateKeyboardEvent(src_ref, 0, false) };
        if !ev_u.is_null() {
            let _g = CfGuard(ev_u);
            post_cg_event(ev_u, use_global, cached.pid, Some(cached.window_id), None);
        }
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: if use_global { "global".into() } else { "app_post".into() },
        message: format!("Typed {} char(s) on macOS.", params.text.chars().count()),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn press_key(
    params: &PressKeyParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let parsed = parse_key_spec(&params.key)?;
    let cached = resolve_cached_mac(session, &params.app, params.window_id)?;
    let live_title = live_window_title_for_id(cached.window_id);
    if cfg.safety_mode.is_active() {
        check_sensitive_mac(&cached.app_name, &live_title, cfg, false)?;
        let is_term = safety::is_terminal_context("", "", &cached.app_name);
        safety::check_shortcut_exfiltration(&parsed, is_term, cfg.safety_mode, params.confirm)?;
        if cfg.safety_mode.is_strict() {
            safety::check_press_key(&parsed, None, Some(&live_title), params.confirm)?;
        }
    }
    let (kc, needs_shift) = crate::keys::to_macos_keycode_with_shift(parsed.key).ok_or_else(|| {
        DesktopError::invalid_args(format!("Unsupported macOS key `{}`", params.key))
    })?;
    let use_global = params.key_method == "global"
        || (params.key_method == "auto" && !parsed.modifiers.is_empty() && cfg.allow_global_input);
    if params.key_method == "global" && !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "key_method `global` requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }
    let mut flags: u64 = if needs_shift { 1 << 17 } else { 0 };
    for m in &parsed.modifiers {
        flags |= match m {
            Modifier::Shift => 1 << 17,
            Modifier::Ctrl => 1 << 18,
            Modifier::Alt => 1 << 19,
            Modifier::Super => 1 << 20,
        };
    }
    let _src = private_event_source();
    let src_ref = _src.as_ref().map(|g| g.0).unwrap_or(ptr::null());
    for down in [true, false] {
        let ev = unsafe { CGEventCreateKeyboardEvent(src_ref, kc, down) };
        if !ev.is_null() {
            let _g = CfGuard(ev);
            if flags != 0 {
                unsafe { CGEventSetFlags(ev, flags) };
            }
            post_cg_event(ev, use_global, cached.pid, Some(cached.window_id), None);
        }
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: if use_global { "global".into() } else { "app_post".into() },
        message: format!("Pressed `{}` on macOS.", params.key),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn set_value(
    params: &SetValueParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let cached = resolve_cached_mac(session, &params.app, params.window_id)?;
    let live_title = live_window_title_for_id(cached.window_id);
    check_sensitive_mac(&cached.app_name, &live_title, cfg, false)?;
    let rec = lookup_cached_mac_element(
        &cached,
        params.element_index,
        params.element_id.as_deref(),
    )?;
    if cfg.safety_mode.is_active() {
        if !params.value.is_empty() {
            let is_term = safety::is_terminal_context(&rec.role, &rec.class_name, &cached.app_name);
            safety::check_type_text(&params.value, is_term, params.confirm)?;
        }
        if cfg.safety_mode.is_strict() {
            safety::check_target_element(&rec.role, &rec.name, &live_title, params.confirm)?;
        }
    }
    let el = find_live_ax_element(cached.pid, &rec.runtime_id)?;
    let attr = cf_str("AXValue").ok_or_else(|| DesktopError::action_failed("cf_str"))?;
    let val = cf_str(&params.value).ok_or_else(|| DesktopError::invalid_args("Invalid UTF-8 value"))?;
    let err = unsafe { AXUIElementSetAttributeValue(el.0, attr.0, val.0) };
    if err != 0 {
        return Err(DesktopError::not_supported(format!(
            "AXUIElementSetAttributeValue(AXValue) failed on [{}] ({err})",
            rec.index
        )));
    }
    let verified = !rec.is_password
        && ax_copy(el.0, "AXValue")
            .and_then(|g| cf_to_string(g.0))
            .is_some_and(|cur| cur == params.value);
    Ok(ActionReceipt {
        delivery: if verified {
            DeliveryStatus::DeliveredVerified
        } else {
            DeliveryStatus::DeliveredUnverified
        },
        via: "ax_value".into(),
        message: format!("Set value on [{}] {} on macOS.", rec.index, rec.role),
        window_id: cached.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn focus_window(
    params: &FocusWindowParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    let win = if let Some(wid) = params.window_id {
        raw_windows()
            .into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| DesktopError::stale(format!("Window ID {wid} not found")))?
    } else {
        list_windows(&params.app, None)?.into_iter().next().unwrap()
    };
    let script = format!(
        "tell application \"System Events\" to set frontmost of (first process whose unix id is {}) to true",
        win.pid
    );
    let status = std::process::Command::new("osascript")
        .args(["-e", &script])
        .status()
        .map_err(|e| DesktopError::action_failed(format!("osascript failed: {e}")))?;
    if !status.success() {
        return Err(DesktopError::action_failed(
            "Could not activate target application on macOS",
        ));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "osascript".into(),
        message: format!("Focused `{}` on macOS.", win.title),
        window_id: win.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn capture_screen(
    params: &CaptureScreenParams,
    _session: &SessionStore,
) -> Result<ScreenCapture, DesktopError> {
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        return Err(DesktopError::perm_denied(
            "macOS Screen Recording permission is not granted.",
        ));
    }
    let layout = list_displays()?;
    let (display_id, target_did, bounds, scale_factor, displays) = if let Some(ref disp) = params.display {
        if disp.eq_ignore_ascii_case("all") {
            ("all".into(), None, layout.virtual_bounds, 1.0, layout.displays.clone())
        } else if disp.eq_ignore_ascii_case("primary") {
            let d = layout
                .displays
                .iter()
                .find(|d| d.is_primary)
                .or_else(|| layout.displays.first())
                .ok_or_else(|| DesktopError::state_unavailable("No active displays found"))?
                .clone();
            (
                d.id.clone(),
                d.name.strip_prefix("Display ").and_then(|s| s.parse::<u32>().ok()),
                d.bounds,
                d.scale_factor,
                vec![d],
            )
        } else if let Some(d) = layout.displays.iter().find(|d| d.id == *disp).cloned() {
            (
                d.id.clone(),
                d.name.strip_prefix("Display ").and_then(|s| s.parse::<u32>().ok()),
                d.bounds,
                d.scale_factor,
                vec![d],
            )
        } else {
            return Err(DesktopError::invalid_args(format!(
                "Display `{disp}` not found"
            )));
        }
    } else {
        let d = layout
            .displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| layout.displays.first())
            .ok_or_else(|| DesktopError::state_unavailable("No active displays found"))?
            .clone();
        (
            d.id.clone(),
            d.name.strip_prefix("Display ").and_then(|s| s.parse::<u32>().ok()),
            d.bounds,
            d.scale_factor,
            vec![d],
        )
    };

    let img = if let Some(ref p_app) = params.private_app {
        let wins = list_windows(p_app, None)?;
        let wid = wins[0].window_id as u32;
        unsafe { CGWindowListCreateImage(CG_RECT_NULL, 8, wid, 1) }
    } else if let Some(did) = target_did {
        let local_rect = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: bounds.width,
                height: bounds.height,
            },
        };
        unsafe { CGDisplayCreateImageForRect(did, local_rect) }
    } else {
        let rect = CGRect {
            origin: CGPoint { x: bounds.x, y: bounds.y },
            size: CGSize {
                width: bounds.width,
                height: bounds.height,
            },
        };
        // kCGWindowListOptionOnScreenOnly = 1
        unsafe { CGWindowListCreateImage(rect, 1, 0, 0) }
    };
    let (b64, meta) = cg_image_to_encoded(
        img,
        params.max_image_edge,
        params.image_format,
        params.max_image_bytes,
        params.region,
        &[],
    )
    .map_err(DesktopError::state_unavailable)?;

    let unchanged = params.only_if_changed
        && !meta.image_hash.is_empty()
        && params.since_image_hash.as_deref() == Some(meta.image_hash.as_str());

    Ok(ScreenCapture {
        display_id,
        bounds,
        scale_factor,
        displays,
        image_meta: meta,
        screenshot_base64: if unchanged { String::new() } else { b64 },
        unchanged,
    })
}

pub fn move_window(
    params: &MoveWindowParams,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let win = if let Some(wid) = params.window_id {
        raw_windows()
            .into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| DesktopError::stale(format!("Window ID {wid} not found")))?
    } else {
        list_windows(&params.app, None)?.into_iter().next().unwrap()
    };
    let app_el = unsafe { AXUIElementCreateApplication(win.pid as i32) };
    if app_el.is_null() {
        return Err(DesktopError::state_unavailable("AXUIElementCreateApplication returned null"));
    }
    let _app_g = CfGuard(app_el);
    let win_el = ax_copy(app_el, "AXFocusedWindow")
        .or_else(|| ax_copy(app_el, "AXMainWindow"))
        .ok_or_else(|| DesktopError::stale("No AX window handle found for target app"))?;

    let (tx, ty) = if let Some(ref d_id) = params.display {
        let layout = list_displays()?;
        let disp = layout
            .displays
            .iter()
            .find(|d| d.id == *d_id)
            .ok_or_else(|| DesktopError::invalid_args(format!("Unknown display `{d_id}`")))?;
        (
            disp.work_area.x + params.x.unwrap_or(0) as f64,
            disp.work_area.y + params.y.unwrap_or(0) as f64,
        )
    } else {
        (
            params.x.map(|v| v as f64).unwrap_or(win.bounds.x),
            params.y.map(|v| v as f64).unwrap_or(win.bounds.y),
        )
    };
    if params.x.is_some() || params.y.is_some() || params.display.is_some() {
        let pt = CGPoint { x: tx, y: ty };
        let ax_pt = unsafe { AXValueCreate(kAXValueCGPointType, (&pt as *const CGPoint).cast()) };
        if !ax_pt.is_null() {
            let _g = CfGuard(ax_pt);
            if let Some(attr) = cf_str("AXPosition") {
                unsafe { AXUIElementSetAttributeValue(win_el.0, attr.0, ax_pt) };
            }
        }
    }
    if params.width.is_some() || params.height.is_some() {
        let sz = CGSize {
            width: params.width.map(|w| w as f64).unwrap_or(win.bounds.width).max(120.0),
            height: params.height.map(|h| h as f64).unwrap_or(win.bounds.height).max(90.0),
        };
        let ax_sz = unsafe { AXValueCreate(kAXValueCGSizeType, (&sz as *const CGSize).cast()) };
        if !ax_sz.is_null() {
            let _g = CfGuard(ax_sz);
            if let Some(attr) = cf_str("AXSize") {
                unsafe { AXUIElementSetAttributeValue(win_el.0, attr.0, ax_sz) };
            }
        }
    }
    let new_bounds = ax_rect(win_el.0).unwrap_or(Rect {
        x: tx,
        y: ty,
        width: params.width.map(|w| w as f64).unwrap_or(win.bounds.width),
        height: params.height.map(|h| h as f64).unwrap_or(win.bounds.height),
    });
    session.update_window_bounds(win.window_id, new_bounds);
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredVerified,
        via: "ax_window".into(),
        message: format!(
            "Moved/resized window `{}` to ({:.0},{:.0},{:.0}x{:.0}).",
            win.title, new_bounds.x, new_bounds.y, new_bounds.width, new_bounds.height
        ),
        window_id: win.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

static MAC_OVERLAY_STATE: Mutex<Option<(std::process::Child, std::path::PathBuf)>> =
    Mutex::new(None);

pub fn clear_overlays() {
    if let Ok(mut guard) = MAC_OVERLAY_STATE.lock() {
        if let Some((mut old, png_path)) = guard.take() {
            let _ = old.kill();
            let _ = old.wait();
            let _ = std::fs::remove_file(png_path);
        }
    }
}

pub fn annotate_screen(
    params: &AnnotateParams,
    session: &SessionStore,
) -> Result<String, DesktopError> {
    clear_overlays();
    if params.action == AnnotateAction::Clear {
        return Ok("Cleared on-screen annotations.".into());
    }
    if params.items.is_empty() {
        return Err(DesktopError::invalid_args(
            "`items` must not be empty when action is `draw`",
        ));
    }
    let layout = list_displays()?;
    let mut resolved = Vec::with_capacity(params.items.len());
    for item in &params.items {
        let mut rect_opt = None;
        let (bounds, img_meta) = if item.app.is_some() || item.window_id.is_some() {
            let cached_opt = item
                .window_id
                .and_then(|wid| session.get_by_window_id(wid))
                .or_else(|| item.app.as_deref().and_then(|a| session.get(a)));
            if let Some(cached) = cached_opt {
                if item.element_index.is_some() || item.element_id.is_some() {
                    if let Ok(rec) = lookup_cached_mac_element(
                        &cached,
                        item.element_index,
                        item.element_id.as_deref(),
                    ) {
                        rect_opt = rec.bounds;
                    }
                }
                (cached.window_bounds, cached.image_meta.clone())
            } else {
                (layout.virtual_bounds, None)
            }
        } else {
            (layout.virtual_bounds, None)
        };
        let rect = if let Some(r) = rect_opt {
            r
        } else {
            let x = item.x.unwrap_or(bounds.x);
            let y = item.y.unwrap_or(bounds.y);
            let (sx, sy) = resolve_point_to_screen(
                x,
                y,
                item.coord_space,
                item.screenshot_id.as_deref(),
                bounds,
                img_meta.as_deref(),
            )?;
            let (sw, sh) = match item.coord_space {
                CoordSpace::Normalized => (
                    item.width.map(|w| w * bounds.width / 1000.0).unwrap_or(48.0),
                    item.height.map(|h| h * bounds.height / 1000.0).unwrap_or(48.0),
                ),
                CoordSpace::Screenshot => {
                    let (scx, scy) = img_meta
                        .as_ref()
                        .map(|m| (m.scale_x.max(0.01), m.scale_y.max(0.01)))
                        .unwrap_or((1.0, 1.0));
                    (
                        item.width.map(|w| w * scx).unwrap_or(48.0),
                        item.height.map(|h| h * scy).unwrap_or(48.0),
                    )
                }
                _ => (item.width.unwrap_or(48.0), item.height.unwrap_or(48.0)),
            };
            Rect {
                x: sx,
                y: sy,
                width: sw.max(8.0),
                height: sh.max(8.0),
            }
        };
        let to_pt = if let (Some(tx), Some(ty)) = (item.to_x, item.to_y) {
            Some(resolve_point_to_screen(
                tx,
                ty,
                item.coord_space,
                item.screenshot_id.as_deref(),
                bounds,
                img_meta.as_deref(),
            )?)
        } else {
            None
        };
        resolved.push(ResolvedAnnotation {
            shape: item.shape,
            rect,
            to_point: to_pt,
            label: item.label.clone(),
            step: item.step,
            color: parse_color_bgra(item.color.as_deref()),
        });
    }

    let Some((ox, oy, canvas)) = render_annotations(&resolved) else {
        return Err(DesktopError::invalid_args("No drawable annotations"));
    };
    let mut rgba = vec![0u8; canvas.bgra.len()];
    for (src, dst) in canvas
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgba.as_chunks_mut::<4>().0)
    {
        let a = src[3];
        if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            dst.copy_from_slice(&[src[2], src[1], src[0], 255]);
        } else {
            let a32 = a as u32;
            dst[0] = ((src[2] as u32 * 255) / a32).min(255) as u8;
            dst[1] = ((src[1] as u32 * 255) / a32).min(255) as u8;
            dst[2] = ((src[0] as u32 * 255) / a32).min(255) as u8;
            dst[3] = a;
        }
    }
    let png_bytes = crate::image_enc::encode_rgba_png_bytes(&rgba, canvas.width, canvas.height)
        .map_err(|e| DesktopError::action_failed(format!("Overlay PNG encode failed: {e}")))?;

    static NEXT_OV_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let ov_id = NEXT_OV_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let png_path = std::env::temp_dir().join(format!(
        "waystone-mac-overlay-{}-{ov_id}.png",
        std::process::id()
    ));
    std::fs::write(&png_path, &png_bytes)
        .map_err(|e| DesktopError::action_failed(format!("Failed to write overlay PNG: {e}")))?;

    let duration_ms = params.duration_ms.clamp(250, 30_000);
    let cfg_json = serde_json::to_string(&serde_json::json!({
        "ox": ox,
        "oy": oy,
        "w": canvas.width,
        "h": canvas.height,
        "secs": (duration_ms as f64) / 1000.0,
        "png": png_path.to_string_lossy(),
    }))
    .map_err(|e| DesktopError::action_failed(format!("Overlay JSON encode failed: {e}")))?;

    let jxa = "ObjC.import('Cocoa');ObjC.import('Foundation');\
        var env=$.NSProcessInfo.processInfo.environment;\
        var cfg=JSON.parse(ObjC.unwrap(env.objectForKey('WAYSTONE_ANNOTATE_JSON')||'{}'));\
        var mainH=$.NSScreen.screens.objectAtIndex(0).frame.size.height;\
        var ny=mainH-(cfg.oy+cfg.h);\
        var win=$.NSWindow.alloc.initWithContentRectStyleMaskBackingDefer($.NSMakeRect(cfg.ox,ny,cfg.w,cfg.h),0,2,false);\
        win.setOpaque(false);win.setBackgroundColor($.NSColor.clearColor);\
        win.setIgnoresMouseEvents(true);win.setSharingType(0);win.setLevel(3);\
        var img=$.NSImage.alloc.initWithContentsOfFile(cfg.png);\
        if(img&&!img.isNil()){\
          var iv=$.NSImageView.alloc.initWithFrame($.NSMakeRect(0,0,cfg.w,cfg.h));\
          iv.setImage(img);win.setContentView(iv);\
        }\
        win.orderFrontRegardless();\
        delay(cfg.secs);win.close();\
        $.NSFileManager.defaultManager.removeItemAtPathError(cfg.png,$());";

    let child = std::process::Command::new("osascript")
        .env("WAYSTONE_ANNOTATE_JSON", cfg_json)
        .args(["-l", "JavaScript", "-e", jxa])
        .spawn()
        .map_err(|e| {
            let _ = std::fs::remove_file(&png_path);
            DesktopError::action_failed(format!("Failed to launch macOS overlay: {e}"))
        })?;
    if let Ok(mut guard) = MAC_OVERLAY_STATE.lock() {
        *guard = Some((child, png_path));
    }
    Ok(format!(
        "Rendered {} annotation(s) on-screen for {}ms.",
        resolved.len(),
        duration_ms
    ))
}

pub fn manage_window(
    params: &crate::backend::ManageWindowParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    if params.action == "close" && cfg.safety_mode.is_active() && !params.confirm {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Confirmation required (retry with `confirm: true`): closing a window.",
        ));
    }
    let win = if let Some(wid) = params.window_id {
        raw_windows()
            .into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| DesktopError::stale(format!("Window ID {wid} not found")))?
    } else {
        list_windows(&params.app, None)?
            .into_iter()
            .next()
            .ok_or_else(|| DesktopError::app_not_found(format!("App `{}` not found", params.app)))?
    };
    let layout = list_displays()?;
    let disp = layout
        .displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| layout.displays.first())
        .ok_or_else(|| DesktopError::state_unavailable("No displays found"))?;
    let wa = disp.work_area;
    match params.action.as_str() {
        "snap_left" | "snap_right" | "center" | "maximize" => {
            let (x, y, w, h) = match params.action.as_str() {
                "snap_left" => (wa.x as i32, wa.y as i32, (wa.width / 2.0) as i32, wa.height as i32),
                "snap_right" => ((wa.x + wa.width / 2.0) as i32, wa.y as i32, (wa.width / 2.0) as i32, wa.height as i32),
                "maximize" => (wa.x as i32, wa.y as i32, wa.width as i32, wa.height as i32),
                _ => (
                    (wa.x + (wa.width - win.bounds.width) / 2.0) as i32,
                    (wa.y + (wa.height - win.bounds.height) / 2.0) as i32,
                    win.bounds.width as i32,
                    win.bounds.height as i32,
                ),
            };
            move_window(
                &MoveWindowParams {
                    app: params.app.clone(),
                    window_id: Some(win.window_id),
                    x: Some(x),
                    y: Some(y),
                    width: Some(w),
                    height: Some(h),
                    display: None,
                },
                session,
            )
        }
        "minimize" | "restore" => {
            ensure_ax_permission()?;
            let app_el = unsafe { AXUIElementCreateApplication(win.pid as i32) };
            if app_el.is_null() {
                return Err(DesktopError::state_unavailable(
                    "AXUIElementCreateApplication returned null",
                ));
            }
            let _app_g = CfGuard(app_el);
            let win_el = ax_copy(app_el, "AXFocusedWindow")
                .or_else(|| ax_copy(app_el, "AXMainWindow"))
                .ok_or_else(|| DesktopError::stale("No AX window handle found for target app"))?;
            let attr = cf_str("AXMinimized")
                .ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let val = if params.action == "minimize" {
                unsafe { kCFBooleanTrue }
            } else {
                unsafe { kCFBooleanFalse }
            };
            let err = unsafe { AXUIElementSetAttributeValue(win_el.0, attr.0, val) };
            if err != 0 {
                return Err(DesktopError::action_failed(format!(
                    "AXMinimized set failed with AXError {err}"
                )));
            }
            Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredVerified,
                via: format!("ax:{}", params.action),
                message: format!("Window [{}] action `{}` completed on macOS.", win.window_id, params.action),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            })
        }
        "close" => {
            ensure_ax_permission()?;
            let app_el = unsafe { AXUIElementCreateApplication(win.pid as i32) };
            if app_el.is_null() {
                return Err(DesktopError::state_unavailable(
                    "AXUIElementCreateApplication returned null",
                ));
            }
            let _app_g = CfGuard(app_el);
            let win_el = ax_copy(app_el, "AXFocusedWindow")
                .or_else(|| ax_copy(app_el, "AXMainWindow"))
                .ok_or_else(|| DesktopError::stale("No AX window handle found for target app"))?;
            let close_btn = ax_copy(win_el.0, "AXCloseButton")
                .ok_or_else(|| DesktopError::not_supported("Window does not expose AXCloseButton"))?;
            let press = cf_str("AXPress")
                .ok_or_else(|| DesktopError::action_failed("cf_str"))?;
            let err = unsafe { AXUIElementPerformAction(close_btn.0, press.0) };
            if err != 0 {
                return Err(DesktopError::action_failed(format!(
                    "AXCloseButton AXPress failed with AXError {err}"
                )));
            }
            session.remove_window(win.window_id);
            Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredVerified,
                via: "ax:close".into(),
                message: format!("Closed window [{}] on macOS.", win.window_id),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            })
        }
        other => Err(DesktopError::invalid_args(format!(
            "Unsupported manage_window action `{other}`"
        ))),
    }
}

pub fn clipboard_op(
    params: &crate::backend::ClipboardParams,
    cfg: &DesktopConfig,
) -> Result<String, DesktopError> {
    match params.action.as_str() {
        "read" => {
            let out = std::process::Command::new("pbpaste")
                .output()
                .map_err(|e| DesktopError::action_failed(format!("pbpaste failed: {e}")))?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            if cfg.safety_mode.is_active() {
                Ok(redact_secrets_in_text(&text).into_owned())
            } else {
                Ok(text)
            }
        }
        "write" | "clear" => {
            use std::io::Write;
            let text = if params.action == "clear" {
                ""
            } else {
                params.text.as_deref().unwrap_or("")
            };
            let mut child = std::process::Command::new("pbcopy")
                .stdin(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| DesktopError::action_failed(format!("pbcopy failed: {e}")))?;
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            Ok(if params.action == "clear" {
                "Clipboard cleared.".into()
            } else {
                format!("Wrote {} char(s) to clipboard.", text.chars().count())
            })
        }
        other => Err(DesktopError::invalid_args(format!(
            "Unsupported clipboard action `{other}`"
        ))),
    }
}


pub fn element_at_point(
    params: &crate::backend::ElementAtPointParams,
    _cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<crate::model::ElementAtPointResult, DesktopError> {
    let cached = params
        .window_id
        .and_then(|wid| session.get_by_window_id(wid))
        .or_else(|| params.app.as_deref().and_then(|a| session.get(a)));
    let bounds = cached
        .as_ref()
        .map(|c| c.window_bounds)
        .unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        });
    let (sx, sy) = resolve_point_to_screen(
        params.x,
        params.y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        bounds,
        cached.as_ref().and_then(|c| c.image_meta.as_deref()),
    )?;
    let element = cached.as_ref().and_then(|c| {
        c.elements
            .iter()
            .filter(|e| {
                e.bounds.is_some_and(|b| {
                    sx >= b.x && sx <= b.x + b.width && sy >= b.y && sy <= b.y + b.height
                })
            })
            .min_by(|a, b| {
                let aa = a.bounds.map(|r| r.width * r.height).unwrap_or(f64::INFINITY);
                let ba = b.bounds.map(|r| r.width * r.height).unwrap_or(f64::INFINITY);
                aa.partial_cmp(&ba).unwrap_or(std::cmp::Ordering::Equal)
            })
            .cloned()
    });
    Ok(crate::model::ElementAtPointResult {
        screen_x: sx,
        screen_y: sy,
        window_id: cached.as_ref().map(|c| c.window_id),
        pid: cached.as_ref().map(|c| c.pid),
        app_name: cached.as_ref().map(|c| c.app_name.clone()),
        is_occluded: false,
        occluding_window_title: None,
        occluding_pid: None,
        element,
    })
}

pub fn get_focused_element(
    params: &crate::backend::FocusedElementParams,
    _cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<crate::model::FocusedElementResult, DesktopError> {
    let cached = params
        .window_id
        .and_then(|wid| session.get_by_window_id(wid))
        .or_else(|| params.app.as_deref().and_then(|a| session.get(a)));
    let element = cached
        .as_ref()
        .and_then(|c| c.elements.iter().find(|e| e.is_focused).cloned());
    Ok(crate::model::FocusedElementResult {
        app_name: cached.as_ref().map(|c| c.app_name.clone()),
        pid: cached.as_ref().map(|c| c.pid),
        window_id: cached.as_ref().map(|c| c.window_id),
        element,
        selected_text: None,
        caret_rect: None,
    })
}
