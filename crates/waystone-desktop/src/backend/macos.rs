#![allow(non_snake_case, non_upper_case_globals)]

use std::ffi::{c_void, CStr};
use std::ptr;
use std::time::Instant;

use crate::backend::{
    ClickParams, DesktopConfig, DragParams, FocusWindowParams, GetStateParams, PressKeyParams,
    QueryParams, QueryResult, ScrollParams, SecondaryActionParams, SetValueParams, TypeTextParams,
};
use crate::image_enc::{capture_to_encoded_image, ImageFormat, DEFAULT_MAX_IMAGE_BYTES};
use crate::keys::{parse_key_spec, to_macos_keycode, Modifier};
use crate::model::{
    format_element_line, hash_tree_text, is_prunable_wrapper, limit_text, name_digest,
    ActionReceipt, AppInfo, AppSnapshot, DeliveryStatus, DesktopError, DisplayInfo, DisplayLayout,
    ElementRecord, ImageMeta, Rect, TextLimit, WindowInfo,
};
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
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const i8,
        encoding: u32,
    ) -> CFStringRef;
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
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> i32;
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
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGEventPostToPid(pid: i32, event: CGEventRef);
    fn CGMainDisplayID() -> u32;
    fn CGGetActiveDisplayList(max_displays: u32, active_displays: *mut u32, display_count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
}

const kCFStringEncodingUTF8: u32 = 0x0800_0100;
const kCFNumberSInt32Type: i32 = 3;
const kCFNumberSInt64Type: i32 = 4;
const kCFNumberFloat64Type: i32 = 6;
const kAXValueCGPointType: u32 = 1;
const kAXValueCGSizeType: u32 = 2;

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
    let mut buf = vec![0i8; 2048];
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
            is_focused: i == 0,
            is_minimized: false,
            is_maximized: false,
            is_popup: false,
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

#[allow(clippy::too_many_arguments)]
fn walk_ax(
    el: AXUIElementRef,
    win_id: i64,
    win_bounds: Rect,
    depth: usize,
    max_depth: usize,
    max_nodes: usize,
    limit: TextLimit,
    elements: &mut Vec<ElementRecord>,
    lines: &mut Vec<String>,
) {
    if depth > max_depth || elements.len() >= max_nodes {
        return;
    }
    let role = ax_copy(el, "AXRole")
        .and_then(|g| cf_to_string(g.0))
        .unwrap_or_else(|| "AXElement".into());
    let name = ax_copy(el, "AXTitle")
        .or_else(|| ax_copy(el, "AXDescription"))
        .and_then(|g| cf_to_string(g.0))
        .map(|s| limit_text(&s, limit))
        .unwrap_or_default();
    let is_pw = role == "AXSecureTextField";
    let value = if is_pw {
        Some("[REDACTED]".into())
    } else {
        ax_copy(el, "AXValue")
            .and_then(|g| cf_to_string(g.0))
            .filter(|s| !s.is_empty())
            .map(|s| limit_text(&s, limit))
    };
    let bounds = ax_rect(el);
    let prune = depth > 0 && is_prunable_wrapper(&role, &name, value.as_deref(), &[], false);

    let child_depth = if prune {
        depth
    } else {
        let idx = elements.len() + 1;
        let rec = ElementRecord {
            index: idx,
            element_id: format!("rt:{idx}"),
            runtime_id: vec![idx as i32],
            automation_id: String::new(),
            name: name.clone(),
            name_digest: name_digest(&name),
            role,
            class_name: String::new(),
            value,
            is_enabled: true,
            is_focused: false,
            is_password: is_pw,
            toggle_state: None,
            native_hwnd: 0,
            window_hwnd: win_id,
            bounds,
            actions: Vec::new(),
        };
        lines.push(format_element_line(depth, &rec, win_bounds));
        elements.push(rec);
        depth + 1
    };

    if let Some(children) = ax_copy(el, "AXChildren") {
        let count = unsafe { CFArrayGetCount(children.0) };
        for i in 0..count {
            if elements.len() >= max_nodes {
                break;
            }
            let child = unsafe { CFArrayGetValueAtIndex(children.0, i) };
            if !child.is_null() {
                walk_ax(
                    child,
                    win_id,
                    win_bounds,
                    child_depth,
                    max_depth,
                    max_nodes,
                    limit,
                    elements,
                    lines,
                );
            }
        }
    }
}

fn capture_mac_window(
    wid: u32,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
) -> Result<(String, ImageMeta), String> {
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        return Err("macOS Screen Recording permission is not granted.".into());
    }
    let null_rect = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: 0.0,
            height: 0.0,
        },
    };
    // kCGWindowListOptionIncludingWindow = 8, kCGWindowImageBoundsIgnoreFraming = 1
    let img = unsafe { CGWindowListCreateImage(null_rect, 8, wid, 1) };
    if img.is_null() {
        return Err("CGWindowListCreateImage returned null".into());
    }
    let w = unsafe { CGImageGetWidth(img) } as u32;
    let h = unsafe { CGImageGetHeight(img) } as u32;
    if w < 24 || h < 24 {
        unsafe { CGImageRelease(img) };
        return Err(format!("Window image too small ({w}x{h})"));
    }
    let cs = unsafe { CGColorSpaceCreateDeviceRGB() };
    let bpr = (w as usize) * 4;
    let mut bgra = vec![0u8; bpr * (h as usize)];
    // kCGImageAlphaPremultipliedFirst (2) | kCGBitmapByteOrder32Little (8192) = 8194 -> BGRA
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
    if !ctx.is_null() {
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
        }
    }
    unsafe {
        CGColorSpaceRelease(cs);
        CGImageRelease(img);
    }
    capture_to_encoded_image(bgra, w, h, max_edge, format, max_bytes, region)
        .map_err(|e| e.to_string())
}

pub fn get_app_state(
    params: &GetStateParams,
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
                walk_ax(
                    focused_win.0,
                    win.window_id,
                    win.bounds,
                    0,
                    params.max_tree_depth,
                    params.max_tree_nodes,
                    params.text_limit,
                    &mut elements,
                    &mut lines,
                );
            }
        }
    } else {
        session.invalidate_ax(&params.app);
    }

    let mut image_meta = None;
    let mut screenshot_base64 = None;
    if params.include_screenshot {
        match capture_mac_window(
            win.window_id as u32,
            params.max_image_edge,
            params.image_format,
            params.max_image_bytes,
            params.region,
        ) {
            Ok((b64, meta)) => {
                screenshot_base64 = Some(b64);
                image_meta = Some(meta);
            }
            Err(e) => notes.push(e),
        }
    }

    let tree_text = lines.join("\n");
    let tree_hash = hash_tree_text(&tree_text);
    session.put(CachedAppState {
        app_key: SessionStore::normalize_key(&params.app),
        app_name: win.class_name.clone(),
        pid: win.pid,
        window_id: win.window_id,
        window_bounds: win.bounds,
        image_meta: image_meta.clone(),
        elements: elements.clone(),
        tree_hash,
        ax_valid: params.include_ax,
        updated_at: Instant::now(),
    });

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
        ax_included: params.include_ax,
        tree_hash,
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
    })
}

pub fn query_elements(
    params: &QueryParams,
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
        },
        session,
    )?;
    let visited = snap.elements.len();
    let mut matches = Vec::new();
    let mut truncated = false;
    for mut rec in snap.elements {
        if let Some(ref rq) = params.role {
            if !rec.role.eq_ignore_ascii_case(rq) {
                continue;
            }
        }
        if let Some(ref tq) = params.text {
            let hit = if params.exact {
                rec.name == *tq || rec.value.as_deref() == Some(tq.as_str())
            } else {
                let l = tq.to_ascii_lowercase();
                rec.name.to_ascii_lowercase().contains(&l)
            };
            if !hit {
                continue;
            }
        }
        if matches.len() >= params.limit {
            truncated = true;
            break;
        }
        rec.index = matches.len() + 1;
        matches.push(rec);
    }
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

pub fn click(
    params: &ClickParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let cached = session.get(&params.app).ok_or_else(|| {
        DesktopError::stale("Call `get_app_state` first before clicking on macOS.")
    })?;

    let (sx, sy) = if let Some(idx) = params.element_index {
        let rec = cached
            .elements
            .iter()
            .find(|e| e.index == idx)
            .ok_or_else(|| DesktopError::stale(format!("Element index {idx} not found")))?;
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
            cached.image_meta.as_ref(),
        )?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide `element_index` or `x` and `y`",
        ));
    };

    if params.click_method == "global" && !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "click_method `global` requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }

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
    for _ in 0..params.click_count.max(1) {
        let ev_d = unsafe { CGEventCreateMouseEvent(ptr::null(), down_t, pt, btn) };
        let ev_u = unsafe { CGEventCreateMouseEvent(ptr::null(), up_t, pt, btn) };
        if !ev_d.is_null() {
            let _g = CfGuard(ev_d);
            unsafe {
                if use_global {
                    CGEventPost(0, ev_d);
                } else {
                    CGEventPostToPid(cached.pid as i32, ev_d);
                }
            }
        }
        if !ev_u.is_null() {
            let _g = CfGuard(ev_u);
            unsafe {
                if use_global {
                    CGEventPost(0, ev_u);
                } else {
                    CGEventPostToPid(cached.pid as i32, ev_u);
                }
            }
        }
    }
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

pub fn perform_secondary_action(
    params: &SecondaryActionParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let _ = AXUIElementPerformAction;
    let _ = kCFNumberSInt32Type;
    Err(DesktopError::not_supported(format!(
        "Secondary action `{}` requires direct AX element handle on macOS",
        params.action
    )))
}

pub fn scroll(
    _params: &ScrollParams,
    _cfg: &DesktopConfig,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    Err(DesktopError::not_supported(
        "Scroll is not yet implemented on this macOS build",
    ))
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
    let cached = session.get(&params.app).ok_or_else(|| {
        DesktopError::stale("Call `get_app_state` first.")
    })?;
    let (fx, fy) = resolve_point_to_screen(
        params.from_x,
        params.from_y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        cached.window_bounds,
        cached.image_meta.as_ref(),
    )?;
    let (tx, ty) = resolve_point_to_screen(
        params.to_x,
        params.to_y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        cached.window_bounds,
        cached.image_meta.as_ref(),
    )?;
    for (t, x, y) in [(1u32, fx, fy), (6u32, tx, ty), (2u32, tx, ty)] {
        let ev = unsafe { CGEventCreateMouseEvent(ptr::null(), t, CGPoint { x, y }, 0) };
        if !ev.is_null() {
            let _g = CfGuard(ev);
            unsafe { CGEventPost(0, ev) };
        }
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "global".into(),
        message: "Drag delivered via global pointer path.".into(),
        window_id: cached.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn type_text(
    params: &TypeTextParams,
    _cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let cached = session.get(&params.app).ok_or_else(|| {
        DesktopError::stale("Call `get_app_state` first.")
    })?;
    let utf16: Vec<u16> = params.text.encode_utf16().collect();
    let ev_d = unsafe { CGEventCreateKeyboardEvent(ptr::null(), 0, true) };
    let ev_u = unsafe { CGEventCreateKeyboardEvent(ptr::null(), 0, false) };
    if !ev_d.is_null() {
        let _g = CfGuard(ev_d);
        unsafe {
            CGEventKeyboardSetUnicodeString(ev_d, utf16.len(), utf16.as_ptr());
            CGEventPostToPid(cached.pid as i32, ev_d);
        }
    }
    if !ev_u.is_null() {
        let _g = CfGuard(ev_u);
        unsafe { CGEventPostToPid(cached.pid as i32, ev_u) };
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "app_post".into(),
        message: format!("Typed {} char(s) on macOS.", params.text.chars().count()),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn press_key(
    params: &PressKeyParams,
    _cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let parsed = parse_key_spec(&params.key)?;
    let kc = to_macos_keycode(parsed.key).ok_or_else(|| {
        DesktopError::invalid_args(format!("Unsupported macOS key `{}`", params.key))
    })?;
    let cached = session.get(&params.app).ok_or_else(|| {
        DesktopError::stale("Call `get_app_state` first.")
    })?;
    let mut flags: u64 = 0;
    for m in &parsed.modifiers {
        flags |= match m {
            Modifier::Shift => 1 << 17,
            Modifier::Ctrl => 1 << 18,
            Modifier::Alt => 1 << 19,
            Modifier::Super => 1 << 20,
        };
    }
    for down in [true, false] {
        let ev = unsafe { CGEventCreateKeyboardEvent(ptr::null(), kc, down) };
        if !ev.is_null() {
            let _g = CfGuard(ev);
            unsafe {
                if flags != 0 {
                    CGEventSetFlags(ev, flags);
                }
                CGEventPostToPid(cached.pid as i32, ev);
            }
        }
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "app_post".into(),
        message: format!("Pressed `{}` on macOS.", params.key),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn set_value(
    params: &SetValueParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_ax_permission()?;
    let _ = AXUIElementSetAttributeValue;
    Err(DesktopError::not_supported(format!(
        "set_value on element [{}] is not yet wired to AXUIElementSetAttributeValue",
        params.element_index
    )))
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
    _params: &crate::backend::CaptureScreenParams,
) -> Result<crate::backend::ScreenCapture, DesktopError> {
    Err(DesktopError::not_supported(
        "capture_screen is not yet implemented on macOS",
    ))
}

pub fn move_window(
    _params: &crate::backend::MoveWindowParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    Err(DesktopError::not_supported(
        "move_window is not yet implemented on macOS",
    ))
}
