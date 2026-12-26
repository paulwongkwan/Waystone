//! Cross-platform parsers and pure helpers for Linux Desktop Pilot (Wayland, X11, Hyprland,
//! Sway, Niri, KDE Plasma, GNOME, wlroots). Kept outside `#[cfg(target_os = "linux")]` so
//! every parser, coordinate clamp, crop routine, and session detector is compiled, clippy-checked,
//! and unit-tested on all host platforms.

#![allow(dead_code)]

use crate::model::{DisplayInfo, DisplayLayout, Rect, WindowInfo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Wayland,
    X11,
    Headless,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxCompositor {
    Hyprland,
    Sway,
    Niri,
    Gnome,
    Kde,
    Cosmic,
    Wlroots,
    X11,
    Unknown,
}

/// Properly classifies a Linux graphical session.
///
/// Crucially, Wayland desktops almost always ALSO set `DISPLAY` for XWayland.
/// Checking `WAYLAND_DISPLAY` / `XDG_SESSION_TYPE=wayland` FIRST avoids the classic
/// XWayland trap where native Wayland windows and screenshots are missed.
pub fn detect_session_kind(
    wayland_display: Option<&str>,
    x11_display: Option<&str>,
    xdg_session_type: Option<&str>,
) -> SessionKind {
    let has_wl = wayland_display.is_some_and(|s| !s.trim().is_empty());
    let has_x = x11_display.is_some_and(|s| !s.trim().is_empty());
    let xdg_low = xdg_session_type
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    if has_wl || xdg_low == "wayland" {
        SessionKind::Wayland
    } else if has_x || xdg_low == "x11" {
        SessionKind::X11
    } else {
        SessionKind::Headless
    }
}

pub fn detect_compositor(
    session: SessionKind,
    hyprland_sig: Option<&str>,
    swaysock: Option<&str>,
    niri_socket: Option<&str>,
    xdg_current_desktop: Option<&str>,
) -> LinuxCompositor {
    if hyprland_sig.is_some_and(|s| !s.trim().is_empty()) {
        return LinuxCompositor::Hyprland;
    }
    if swaysock.is_some_and(|s| !s.trim().is_empty()) {
        return LinuxCompositor::Sway;
    }
    if niri_socket.is_some_and(|s| !s.trim().is_empty()) {
        return LinuxCompositor::Niri;
    }
    let desk = xdg_current_desktop
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if desk.contains("hyprland") {
        return LinuxCompositor::Hyprland;
    }
    if desk.contains("sway") {
        return LinuxCompositor::Sway;
    }
    if desk.contains("niri") {
        return LinuxCompositor::Niri;
    }
    if desk.contains("cosmic") {
        return LinuxCompositor::Cosmic;
    }
    if desk.contains("kde") || desk.contains("plasma") {
        return LinuxCompositor::Kde;
    }
    if desk.contains("gnome") || desk.contains("ubuntu") || desk.contains("pop") {
        return LinuxCompositor::Gnome;
    }
    if desk.contains("wlroots")
        || desk.contains("wayfire")
        || desk.contains("river")
        || desk.contains("labwc")
    {
        return LinuxCompositor::Wlroots;
    }
    match session {
        SessionKind::X11 => LinuxCompositor::X11,
        SessionKind::Wayland => LinuxCompositor::Wlroots,
        SessionKind::Headless => LinuxCompositor::Unknown,
    }
}

/// Strips ANSI CSI escape sequences (e.g. `\x1b[32m`) from CLI output like `kscreen-doctor -o`.
pub fn strip_ansi_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Parses effective UID (`euid`) from `/proc/<pid>/status`.
pub fn parse_proc_status_euid(status_text: &str) -> Option<u32> {
    for line in status_text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            // Format: Real Effective Saved Filesystem
            if let Some(euid) = rest.split_whitespace().nth(1) {
                return euid.parse::<u32>().ok();
            }
        }
    }
    None
}

/// Parses `Xft.dpi: 144` from X11 `RESOURCE_MANAGER` property text.
pub fn parse_xft_dpi(resource_manager: &str) -> Option<f64> {
    for line in resource_manager.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("xft.dpi") {
                if let Ok(dpi) = v.trim().parse::<f64>() {
                    if dpi.is_finite() && (48.0..=576.0).contains(&dpi) {
                        return Some(dpi);
                    }
                }
            }
        }
    }
    None
}

/// Computes X11 scale factor from `Xft.dpi`, `GDK_SCALE`, and `QT_SCALE_FACTOR`.
pub fn compute_x11_scale_factor(
    xft_dpi: Option<f64>,
    gdk_scale: Option<&str>,
    qt_scale_factor: Option<&str>,
) -> f64 {
    if let Some(dpi) = xft_dpi {
        let s = (dpi / 96.0).clamp(0.5, 4.0);
        if (s - 1.0).abs() > 0.01 {
            return (s * 100.0).round() / 100.0;
        }
    }
    for env_v in [gdk_scale, qt_scale_factor].into_iter().flatten() {
        if let Ok(s) = env_v.trim().parse::<f64>() {
            if s.is_finite() && (0.5..=4.0).contains(&s) && (s - 1.0).abs() > 0.01 {
                return (s * 100.0).round() / 100.0;
            }
        }
    }
    1.0
}

/// Clamps an X11 root-window `get_image` rectangle to `[0..root_w, 0..root_h]` so partially
/// off-screen windows never trigger X11 `BadMatch` protocol errors.
/// Returns `(clamped_x, clamped_y, clamped_w, clamped_h, extra_offset_x, extra_offset_y)`.
pub fn clamp_x11_capture_rect(
    req_x: f64,
    req_y: f64,
    req_w: f64,
    req_h: f64,
    root_w: u16,
    root_h: u16,
) -> Option<(i16, i16, u16, u16, f64, f64)> {
    if root_w == 0 || root_h == 0 || req_w <= 0.0 || req_h <= 0.0 {
        return None;
    }
    let rx0 = req_x.round();
    let ry0 = req_y.round();
    let rx1 = (req_x + req_w).round();
    let ry1 = (req_y + req_h).round();

    let cx0 = rx0.clamp(0.0, root_w as f64);
    let cy0 = ry0.clamp(0.0, root_h as f64);
    let cx1 = rx1.clamp(0.0, root_w as f64);
    let cy1 = ry1.clamp(0.0, root_h as f64);

    let cw = (cx1 - cx0).round();
    let ch = (cy1 - cy0).round();
    if cw < 1.0 || ch < 1.0 {
        return None;
    }
    Some((
        cx0 as i16,
        cy0 as i16,
        cw.min(u16::MAX as f64) as u16,
        ch.min(u16::MAX as f64) as u16,
        cx0 - rx0,
        cy0 - ry0,
    ))
}

/// Crops an RGBA8 buffer from a full-desktop screenshot (e.g. Wayland Portal / Spectacle /
/// gnome-screenshot) down to `target_bounds` relative to `desktop_bounds`, automatically
/// accounting for HiDPI fractional/integer scale between logical `desktop_bounds` and pixel
/// dimensions `(src_w, src_h)`.
pub fn crop_desktop_rgba_to_bounds(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    desktop_bounds: Rect,
    target_bounds: Rect,
) -> Option<(Vec<u8>, u32, u32)> {
    if src_w == 0
        || src_h == 0
        || desktop_bounds.width <= 0.0
        || desktop_bounds.height <= 0.0
        || target_bounds.width <= 0.0
        || target_bounds.height <= 0.0
        || rgba.len() < (src_w as usize).saturating_mul(src_h as usize).saturating_mul(4)
    {
        return None;
    }
    let scale_x = src_w as f64 / desktop_bounds.width;
    let scale_y = src_h as f64 / desktop_bounds.height;

    let px0 = ((target_bounds.x - desktop_bounds.x) * scale_x)
        .round()
        .clamp(0.0, src_w.saturating_sub(1) as f64) as u32;
    let py0 = ((target_bounds.y - desktop_bounds.y) * scale_y)
        .round()
        .clamp(0.0, src_h.saturating_sub(1) as f64) as u32;
    let px1 = (((target_bounds.x + target_bounds.width) - desktop_bounds.x) * scale_x)
        .round()
        .clamp((px0 + 1).min(src_w) as f64, src_w as f64) as u32;
    let py1 = (((target_bounds.y + target_bounds.height) - desktop_bounds.y) * scale_y)
        .round()
        .clamp((py0 + 1).min(src_h) as f64, src_h as f64) as u32;

    let cw = px1.saturating_sub(px0);
    let ch = py1.saturating_sub(py0);
    if cw == 0 || ch == 0 {
        return None;
    }
    if px0 == 0 && py0 == 0 && cw == src_w && ch == src_h {
        return Some((rgba[..(src_w * src_h * 4) as usize].to_vec(), src_w, src_h));
    }

    let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
    let src_stride = (src_w as usize) * 4;
    let dst_stride = (cw as usize) * 4;
    for row in 0..ch as usize {
        let s_off = ((py0 as usize) + row) * src_stride + (px0 as usize) * 4;
        let d_off = row * dst_stride;
        out[d_off..d_off + dst_stride].copy_from_slice(&rgba[s_off..s_off + dst_stride]);
    }
    Some((out, cw, ch))
}

fn assign_display_for_bounds(bounds: Rect, layout: &DisplayLayout) -> (Option<String>, Option<f64>) {
    let (cx, cy) = bounds.center();
    let hit = layout
        .displays
        .iter()
        .find(|d| {
            cx >= d.bounds.x
                && cx < d.bounds.x + d.bounds.width
                && cy >= d.bounds.y
                && cy < d.bounds.y + d.bounds.height
        })
        .or_else(|| layout.displays.first());
    match hit {
        Some(d) => (Some(d.id.clone()), Some(d.scale_factor)),
        None => (None, Some(1.0)),
    }
}

/// Parses `hyprctl monitors -j` JSON into `Vec<DisplayInfo>` (including logical size,
/// fractional scale, and `reserved` bar insets for `work_area`).
pub fn parse_hyprctl_monitors(json_str: &str) -> Vec<DisplayInfo> {
    let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(json_str) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in arr {
        if m.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let scale = m
            .get("scale")
            .and_then(|v| v.as_f64())
            .filter(|s| s.is_finite() && *s > 0.1)
            .unwrap_or(1.0);
        let raw_w = m.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let raw_h = m.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if raw_w <= 0.0 || raw_h <= 0.0 {
            continue;
        }
        let transform = m.get("transform").and_then(|v| v.as_u64()).unwrap_or(0);
        let rotated = matches!(transform, 1 | 3 | 5 | 7);
        let (phys_w, phys_h) = if rotated {
            (raw_h, raw_w)
        } else {
            (raw_w, raw_h)
        };
        let x = m.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y = m.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let lw = (phys_w / scale).round().max(1.0);
        let lh = (phys_h / scale).round().max(1.0);
        let bounds = Rect {
            x,
            y,
            width: lw,
            height: lh,
        };
        // Hyprland `reserved` is [left, top, right, bottom] in logical pixels.
        let (r_left, r_top, r_right, r_bottom) = m
            .get("reserved")
            .and_then(|v| v.as_array())
            .filter(|a| a.len() == 4)
            .map(|a| {
                (
                    a[0].as_f64().unwrap_or(0.0),
                    a[1].as_f64().unwrap_or(0.0),
                    a[2].as_f64().unwrap_or(0.0),
                    a[3].as_f64().unwrap_or(0.0),
                )
            })
            .unwrap_or((0.0, 0.0, 0.0, 0.0));
        let work_area = Rect {
            x: bounds.x + r_left,
            y: bounds.y + r_top,
            width: (bounds.width - r_left - r_right).max(1.0),
            height: (bounds.height - r_top - r_bottom).max(1.0),
        };
        let name = m
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("hyprland")
            .to_string();
        let focused = m.get("focused").and_then(|v| v.as_bool()).unwrap_or(false);
        let dpi = (96.0 * scale).round() as u32;
        out.push(DisplayInfo {
            id: format!("display-{}", out.len() + 1),
            name,
            index: out.len() + 1,
            is_primary: focused,
            bounds,
            work_area,
            dpi_x: dpi,
            dpi_y: dpi,
            scale_factor: scale,
        });
    }
    if !out.is_empty() && !out.iter().any(|d| d.is_primary) {
        out[0].is_primary = true;
    }
    out
}

/// Parses `hyprctl clients -j` into `Vec<WindowInfo>`.
/// Uses the numeric Hyprland `address` (hex) as `window_id` so `hyprctl dispatch` can address
/// windows natively via `address:0x...`!
pub fn parse_hyprctl_clients(
    json_str: &str,
    layout: &DisplayLayout,
    is_elevated_fn: &dyn Fn(u32) -> bool,
) -> Vec<WindowInfo> {
    let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(json_str) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in arr {
        let mapped = c.get("mapped").and_then(|v| v.as_bool()).unwrap_or(true);
        if !mapped {
            continue;
        }
        let addr_str = c.get("address").and_then(|v| v.as_str()).unwrap_or("");
        let wid = i64::from_str_radix(addr_str.trim_start_matches("0x"), 16).unwrap_or(0);
        if wid == 0 {
            continue;
        }
        let pid = c.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let title = c
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let class_name = c
            .get("class")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| c.get("initialClass").and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        let (x, y) = c
            .get("at")
            .and_then(|v| v.as_array())
            .filter(|a| a.len() >= 2)
            .map(|a| (a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)))
            .unwrap_or((0.0, 0.0));
        let (w, h) = c
            .get("size")
            .and_then(|v| v.as_array())
            .filter(|a| a.len() >= 2)
            .map(|a| (a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)))
            .unwrap_or((0.0, 0.0));
        if w < 16.0 || h < 16.0 {
            continue;
        }
        let bounds = Rect {
            x,
            y,
            width: w,
            height: h,
        };
        let focus_hist = c
            .get("focusHistoryID")
            .and_then(|v| v.as_i64())
            .unwrap_or(-1);
        let hidden = c.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false);
        let fullscreen = c
            .get("fullscreen")
            .and_then(|v| v.as_u64().map(|n| n > 0).or_else(|| v.as_bool()))
            .unwrap_or(false);
        let floating = c.get("floating").and_then(|v| v.as_bool()).unwrap_or(false);
        let (display_id, scale_factor) = assign_display_for_bounds(bounds, layout);
        out.push(WindowInfo {
            window_id: wid,
            pid,
            title,
            class_name,
            bounds,
            is_focused: focus_hist == 0,
            is_minimized: hidden,
            is_maximized: fullscreen,
            is_popup: floating && w < 520.0 && h < 420.0,
            is_elevated: is_elevated_fn(pid),
            display_id,
            scale_factor,
        });
    }
    // Order bottom-to-top so `.rev()` finds the focused/topmost window first.
    out.sort_by_key(|w| w.is_focused as u8);
    out
}

/// Parses `swaymsg -t get_outputs` JSON into `Vec<DisplayInfo>`.
pub fn parse_sway_outputs(json_str: &str) -> Vec<DisplayInfo> {
    let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(json_str) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for o in arr {
        if !o.get("active").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let Some(rect) = o.get("rect") else {
            continue;
        };
        let w = rect.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let h = rect.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let bounds = Rect {
            x: rect.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
            y: rect.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
            width: w,
            height: h,
        };
        let scale = o
            .get("scale")
            .and_then(|v| v.as_f64())
            .filter(|s| s.is_finite() && *s > 0.1)
            .unwrap_or(1.0);
        let name = o
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("sway")
            .to_string();
        let focused = o.get("focused").and_then(|v| v.as_bool()).unwrap_or(false);
        let dpi = (96.0 * scale).round() as u32;
        out.push(DisplayInfo {
            id: format!("display-{}", out.len() + 1),
            name,
            index: out.len() + 1,
            is_primary: focused,
            bounds,
            work_area: bounds,
            dpi_x: dpi,
            dpi_y: dpi,
            scale_factor: scale,
        });
    }
    if !out.is_empty() && !out.iter().any(|d| d.is_primary) {
        out[0].is_primary = true;
    }
    out
}

/// Parses `swaymsg -t get_tree` JSON recursively into `Vec<WindowInfo>`.
pub fn parse_sway_tree_windows(
    json_str: &str,
    layout: &DisplayLayout,
    is_elevated_fn: &dyn Fn(u32) -> bool,
) -> Vec<WindowInfo> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    fn walk(
        node: &serde_json::Value,
        in_scratchpad: bool,
        layout: &DisplayLayout,
        is_elevated_fn: &dyn Fn(u32) -> bool,
        out: &mut Vec<WindowInfo>,
    ) {
        let name = node.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let scratch = in_scratchpad || name == "__i3_scratch";
        let node_type = node.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let pid = node.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let wid = node.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let is_leaf = matches!(node_type, "con" | "floating_con") && pid > 0 && wid > 0;
        if is_leaf {
            if let Some(rect) = node.get("rect") {
                let w = rect.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let h = rect.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
                if w >= 16.0 && h >= 16.0 {
                    let bounds = Rect {
                        x: rect.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        y: rect.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        width: w,
                        height: h,
                    };
                    let class_name = node
                        .get("app_id")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            node.get("window_properties")
                                .and_then(|wp| wp.get("class"))
                                .and_then(|v| v.as_str())
                        })
                        .unwrap_or("")
                        .to_string();
                    let focused = node
                        .get("focused")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let visible = node
                        .get("visible")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(!scratch);
                    let fullscreen = node
                        .get("fullscreen_mode")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                        > 0;
                    let (display_id, scale_factor) = assign_display_for_bounds(bounds, layout);
                    out.push(WindowInfo {
                        window_id: wid,
                        pid,
                        title: name.to_string(),
                        class_name,
                        bounds,
                        is_focused: focused,
                        is_minimized: scratch || !visible,
                        is_maximized: fullscreen,
                        is_popup: node_type == "floating_con" && w < 520.0 && h < 420.0,
                        is_elevated: is_elevated_fn(pid),
                        display_id,
                        scale_factor,
                    });
                }
            }
        }
        for key in ["nodes", "floating_nodes"] {
            if let Some(arr) = node.get(key).and_then(|v| v.as_array()) {
                for child in arr {
                    walk(child, scratch, layout, is_elevated_fn, out);
                }
            }
        }
    }
    walk(&root, false, layout, is_elevated_fn, &mut out);
    out.sort_by_key(|w| w.is_focused as u8);
    out
}

/// Parses `niri msg -j outputs` JSON (object map of connector -> output info) into `Vec<DisplayInfo>`.
pub fn parse_niri_outputs(json_str: &str) -> Vec<DisplayInfo> {
    let Ok(map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(json_str)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, v) in map {
        let Some(logical) = v.get("logical").filter(|l| !l.is_null()) else {
            continue;
        };
        let w = logical.get("width").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let h = logical
            .get("height")
            .and_then(|n| n.as_f64())
            .unwrap_or(0.0);
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let x = logical.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let y = logical.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let scale = logical
            .get("scale")
            .and_then(|n| n.as_f64())
            .filter(|s| s.is_finite() && *s > 0.1)
            .unwrap_or(1.0);
        let bounds = Rect {
            x,
            y,
            width: w,
            height: h,
        };
        let dpi = (96.0 * scale).round() as u32;
        out.push(DisplayInfo {
            id: format!("display-{}", out.len() + 1),
            name,
            index: out.len() + 1,
            is_primary: out.is_empty(),
            bounds,
            work_area: bounds,
            dpi_x: dpi,
            dpi_y: dpi,
            scale_factor: scale,
        });
    }
    out
}

/// Parses `niri msg -j windows` JSON array into `Vec<WindowInfo>`.
pub fn parse_niri_windows(
    json_str: &str,
    layout: &DisplayLayout,
    is_elevated_fn: &dyn Fn(u32) -> bool,
) -> Vec<WindowInfo> {
    let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(json_str) else {
        return Vec::new();
    };
    let fallback_bounds = layout
        .displays
        .first()
        .map(|d| d.bounds)
        .unwrap_or(layout.virtual_bounds);
    let mut out = Vec::new();
    for w in arr {
        let wid = w.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        if wid <= 0 {
            continue;
        }
        let pid = w.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let title = w
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let class_name = w
            .get("app_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let is_focused = w
            .get("is_focused")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_floating = w
            .get("is_floating")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let (bw, bh) = w
            .get("layout")
            .and_then(|l| l.get("window_size"))
            .and_then(|a| a.as_array())
            .filter(|a| a.len() >= 2)
            .map(|a| {
                (
                    a[0].as_f64().unwrap_or(fallback_bounds.width),
                    a[1].as_f64().unwrap_or(fallback_bounds.height),
                )
            })
            .unwrap_or((fallback_bounds.width, fallback_bounds.height));
        let bounds = Rect {
            x: fallback_bounds.x,
            y: fallback_bounds.y,
            width: bw.max(16.0),
            height: bh.max(16.0),
        };
        let (display_id, scale_factor) = assign_display_for_bounds(bounds, layout);
        out.push(WindowInfo {
            window_id: wid,
            pid,
            title,
            class_name,
            bounds,
            is_focused,
            is_minimized: false,
            is_maximized: false,
            is_popup: is_floating && bw < 520.0 && bh < 420.0,
            is_elevated: is_elevated_fn(pid),
            display_id,
            scale_factor,
        });
    }
    out.sort_by_key(|w| w.is_focused as u8);
    out
}

/// Parses `wlr-randr` text output into `Vec<DisplayInfo>`.
pub fn parse_wlr_randr_text(output: &str) -> Vec<DisplayInfo> {
    let mut out = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_enabled = true;
    let mut cur_w = 0.0f64;
    let mut cur_h = 0.0f64;
    let mut cur_x = 0.0f64;
    let mut cur_y = 0.0f64;
    let mut cur_scale = 1.0f64;

    let flush = |out: &mut Vec<DisplayInfo>,
                 name: &mut Option<String>,
                 enabled: bool,
                 w: f64,
                 h: f64,
                 x: f64,
                 y: f64,
                 scale: f64| {
        if let Some(n) = name.take() {
            if enabled && w > 0.0 && h > 0.0 {
                let s = if scale.is_finite() && scale > 0.1 {
                    scale
                } else {
                    1.0
                };
                let bounds = Rect {
                    x,
                    y,
                    width: (w / s).round().max(1.0),
                    height: (h / s).round().max(1.0),
                };
                let dpi = (96.0 * s).round() as u32;
                out.push(DisplayInfo {
                    id: format!("display-{}", out.len() + 1),
                    name: n,
                    index: out.len() + 1,
                    is_primary: out.is_empty(),
                    bounds,
                    work_area: bounds,
                    dpi_x: dpi,
                    dpi_y: dpi,
                    scale_factor: s,
                });
            }
        }
    };

    for line in output.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') && !line.trim().is_empty() {
            flush(
                &mut out,
                &mut cur_name,
                cur_enabled,
                cur_w,
                cur_h,
                cur_x,
                cur_y,
                cur_scale,
            );
            cur_name = line.split_whitespace().next().map(str::to_string);
            cur_enabled = true;
            cur_w = 0.0;
            cur_h = 0.0;
            cur_x = 0.0;
            cur_y = 0.0;
            cur_scale = 1.0;
            continue;
        }
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Enabled:") {
            cur_enabled = rest.trim().eq_ignore_ascii_case("yes");
        } else if let Some(rest) = t.strip_prefix("Position:") {
            if let Some((xs, ys)) = rest.trim().split_once(',') {
                if let (Ok(x), Ok(y)) = (xs.trim().parse::<f64>(), ys.trim().parse::<f64>()) {
                    cur_x = x;
                    cur_y = y;
                }
            }
        } else if let Some(rest) = t.strip_prefix("Scale:") {
            if let Ok(s) = rest.trim().parse::<f64>() {
                cur_scale = s;
            }
        } else if t.contains("(preferred, current)") || t.contains("(current)") || t.contains(", current)") {
            if let Some(res) = t.split_whitespace().next() {
                if let Some((ws, hs)) = res.split_once('x') {
                    if let (Ok(w), Ok(h)) = (ws.parse::<f64>(), hs.parse::<f64>()) {
                        cur_w = w;
                        cur_h = h;
                    }
                }
            }
        }
    }
    flush(
        &mut out,
        &mut cur_name,
        cur_enabled,
        cur_w,
        cur_h,
        cur_x,
        cur_y,
        cur_scale,
    );
    out
}

/// Parses `kscreen-doctor -o` text output (stripping ANSI colors) into `Vec<DisplayInfo>`.
pub fn parse_kscreen_doctor_text(output: &str) -> Vec<DisplayInfo> {
    let clean = strip_ansi_escapes(output);
    let mut out = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_enabled = false;
    let mut cur_priority: u32 = u32::MAX;
    let mut cur_x = 0.0f64;
    let mut cur_y = 0.0f64;
    let mut cur_w = 0.0f64;
    let mut cur_h = 0.0f64;
    let mut cur_scale = 1.0f64;

    let flush = |out: &mut Vec<(u32, DisplayInfo)>,
                 name: &mut Option<String>,
                 enabled: bool,
                 priority: u32,
                 x: f64,
                 y: f64,
                 w: f64,
                 h: f64,
                 scale: f64| {
        if let Some(n) = name.take() {
            if enabled && w > 0.0 && h > 0.0 {
                let s = if scale.is_finite() && scale > 0.1 {
                    scale
                } else {
                    1.0
                };
                let bounds = Rect {
                    x,
                    y,
                    width: (w / s).round().max(1.0),
                    height: (h / s).round().max(1.0),
                };
                let dpi = (96.0 * s).round() as u32;
                out.push((
                    priority,
                    DisplayInfo {
                        id: format!("display-{}", out.len() + 1),
                        name: n,
                        index: out.len() + 1,
                        is_primary: priority == 1,
                        bounds,
                        work_area: bounds,
                        dpi_x: dpi,
                        dpi_y: dpi,
                        scale_factor: s,
                    },
                ));
            }
        }
    };

    for line in clean.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Output:") {
            flush(
                &mut out,
                &mut cur_name,
                cur_enabled,
                cur_priority,
                cur_x,
                cur_y,
                cur_w,
                cur_h,
                cur_scale,
            );
            // Format: `Output: 1 DP-1 <uuid>`
            let parts: Vec<&str> = rest.split_whitespace().collect();
            cur_name = parts.get(1).or(parts.first()).map(|s| (*s).to_string());
            cur_enabled = false;
            cur_priority = u32::MAX;
            cur_x = 0.0;
            cur_y = 0.0;
            cur_w = 0.0;
            cur_h = 0.0;
            cur_scale = 1.0;
            continue;
        }
        if t == "enabled" {
            cur_enabled = true;
        } else if let Some(rest) = t.strip_prefix("priority ") {
            cur_priority = rest.trim().parse::<u32>().unwrap_or(u32::MAX);
        } else if let Some(rest) = t.strip_prefix("Geometry:") {
            // Format: `Geometry: 0,0 2560x1440`
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if let Some((xs, ys)) = parts.first().and_then(|p| p.split_once(',')) {
                cur_x = xs.parse::<f64>().unwrap_or(0.0);
                cur_y = ys.parse::<f64>().unwrap_or(0.0);
            }
            if let Some((ws, hs)) = parts.get(1).and_then(|p| p.split_once('x')) {
                cur_w = ws.parse::<f64>().unwrap_or(0.0);
                cur_h = hs.parse::<f64>().unwrap_or(0.0);
            }
        } else if let Some(rest) = t.strip_prefix("Scale:") {
            if let Ok(s) = rest.trim().parse::<f64>() {
                cur_scale = s;
            }
        }
    }
    flush(
        &mut out,
        &mut cur_name,
        cur_enabled,
        cur_priority,
        cur_x,
        cur_y,
        cur_w,
        cur_h,
        cur_scale,
    );
    let mut displays: Vec<DisplayInfo> = out.into_iter().map(|(_, d)| d).collect();
    if !displays.is_empty() && !displays.iter().any(|d| d.is_primary) {
        displays[0].is_primary = true;
    }
    displays
}

/// Parses `hyprctl cursorpos -j` JSON (`{"x": 420, "y": 310}`) into `(i32, i32)`.
pub fn parse_hyprctl_cursorpos(json_str: &str) -> Option<(i32, i32)> {
    let v: serde_json::Value = serde_json::from_str(json_str).ok()?;
    let x = v.get("x")?.as_i64()? as i32;
    let y = v.get("y")?.as_i64()? as i32;
    Some((x, y))
}

/// Parses `wlrctl toplevel list` output (`app_id: title`) into `Vec<WindowInfo>` for wlroots
/// compositors (labwc, Wayfire, River) that lack compositor-specific JSON IPC.
pub fn parse_wlrctl_toplevel_list(output: &str, layout: &DisplayLayout) -> Vec<WindowInfo> {
    let fallback_bounds = layout
        .displays
        .first()
        .map(|d| d.bounds)
        .unwrap_or(layout.virtual_bounds);
    let disp_id = layout.displays.first().map(|d| d.id.clone());
    let scale = layout.displays.first().map(|d| d.scale_factor).or(Some(1.0));
    let mut out = Vec::new();
    for (idx, line) in output.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (app_id, title) = match trimmed.split_once(':') {
            Some((a, t)) => (a.trim().to_string(), t.trim().to_string()),
            None => (trimmed.to_string(), trimmed.to_string()),
        };
        // Tag bit 60 (`0x1000_0000_0000_0000`) so wlrctl synthetic IDs never collide with X11/AT-SPI2.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in app_id.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        for b in title.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= idx as u64;
        let wid = ((h & 0x0fff_ffff_ffff_ffff) | 0x1000_0000_0000_0000) as i64;
        out.push(WindowInfo {
            window_id: wid,
            pid: 0,
            title: if title.is_empty() { app_id.clone() } else { title },
            class_name: app_id,
            bounds: fallback_bounds,
            is_focused: idx == 0,
            is_minimized: false,
            is_maximized: false,
            is_popup: false,
            is_elevated: false,
            display_id: disp_id.clone(),
            scale_factor: scale,
        });
    }
    out
}

/// Returns true if an X11 window's `_NET_WM_DESKTOP` matches `_NET_CURRENT_DESKTOP`
/// (or is sticky `0xFFFF_FFFF` / unspecified).
pub fn is_window_on_current_x11_desktop(
    win_desktop: Option<u32>,
    current_desktop: Option<u32>,
) -> bool {
    match (win_desktop, current_desktop) {
        (Some(wd), Some(cd)) => wd == cd || wd == u32::MAX,
        _ => true,
    }
}

/// Normalizes X11 cursor theme names (from `XFixesGetCursorImageAndName`) to canonical
/// cross-platform `cursor_shape` values matching Windows/macOS.
pub fn normalize_x11_cursor_name(raw: &str) -> Option<String> {
    let low = raw.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }
    let mapped = match low.as_str() {
        "left_ptr" | "default" | "arrow" | "top_left_arrow" => "arrow",
        "xterm" | "text" | "ibeam" | "vertical-text" => "ibeam",
        "hand" | "hand1" | "hand2" | "pointer" | "pointing_hand" => "hand",
        "watch" | "wait" | "clock" => "wait",
        "left_ptr_watch" | "progress" | "half-busy" => "app_starting",
        "crosshair" | "cross" | "tcross" | "plus" => "cross",
        "fleur" | "move" | "all-scroll" | "grabbing" | "closedhand" => "size_all",
        "sb_h_double_arrow" | "ew-resize" | "col-resize" | "size_hor" => "size_we",
        "sb_v_double_arrow" | "ns-resize" | "row-resize" | "size_ver" => "size_ns",
        "top_left_corner" | "bottom_right_corner" | "nwse-resize" | "size_fdiag" => "size_nwse",
        "top_right_corner" | "bottom_left_corner" | "nesw-resize" | "size_bdiag" => "size_nesw",
        "not-allowed" | "no-drop" | "crossed_circle" | "forbidden" => "no",
        "question_arrow" | "help" => "help",
        _ => return Some(low),
    };
    Some(mapped.to_string())
}

/// Resolves the persistent file path for storing the XDG RemoteDesktop Portal `restore_token`.
pub fn portal_restore_token_path(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<std::path::PathBuf> {
    if let Some(xdg) = xdg_config_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(
            std::path::PathBuf::from(xdg)
                .join("Waystone")
                .join("wayland_portal_token"),
        );
    }
    home.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|h| {
            std::path::PathBuf::from(h)
                .join(".config")
                .join("Waystone")
                .join("wayland_portal_token")
        })
}

/// Returns an actionable Linux accessibility hint when AT-SPI2 returns 0 elements for an app.
pub fn atspi_empty_tree_hint(exe: &str, class_name: &str, title: &str) -> String {
    let hay = format!("{exe} {class_name} {title}").to_ascii_lowercase();
    if hay.contains("chrom")
        || hay.contains("electron")
        || hay.contains("code")
        || hay.contains("brave")
        || hay.contains("edge")
        || hay.contains("vivaldi")
        || hay.contains("opera")
        || hay.contains("slack")
        || hay.contains("discord")
        || hay.contains("obsidian")
        || hay.contains("spotify")
    {
        return "AT-SPI2 returned 0 elements for Chromium/Electron app: launch it with `--force-renderer-accessibility` or `ACCESSIBILITY_ENABLED=1`, or pass `include_ocr: true`.".into();
    }
    if hay.contains("firefox") || hay.contains("librewolf") || hay.contains("thunderbird") {
        return "AT-SPI2 returned 0 elements for Gecko/Firefox app: set `GNOME_ACCESSIBILITY=1` or enable `accessibility.force_disabled=0`, or pass `include_ocr: true`.".into();
    }
    if hay.contains("qt")
        || hay.contains("kate")
        || hay.contains("dolphin")
        || hay.contains("konsole")
        || hay.contains("okular")
        || hay.contains("kwrite")
        || hay.contains("plasma")
    {
        return "AT-SPI2 returned 0 elements for Qt/KDE app: set `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1` (and install `qt6-wayland` / `at-spi2-core`), or pass `include_ocr: true`.".into();
    }
    "AT-SPI2 returned 0 elements (enable desktop accessibility or check Flatpak/Snap `org.a11y.Bus` permission, or pass `include_ocr: true`).".into()
}

/// Deduplicates and merges secondary (e.g. XWayland) windows into primary Wayland windows.
pub fn merge_linux_windows(mut primary: Vec<WindowInfo>, secondary: Vec<WindowInfo>) -> Vec<WindowInfo> {
    for w in secondary {
        let dup = primary.iter().any(|p| {
            p.window_id == w.window_id
                || (p.pid != 0
                    && p.pid == w.pid
                    && (p.title == w.title
                        || ((p.bounds.x - w.bounds.x).abs() < 4.0
                            && (p.bounds.y - w.bounds.y).abs() < 4.0
                            && (p.bounds.width - w.bounds.width).abs() < 4.0
                            && (p.bounds.height - w.bounds.height).abs() < 4.0)))
        });
        if !dup {
            primary.push(w);
        }
    }
    primary
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_layout() -> DisplayLayout {
        let d = DisplayInfo {
            id: "display-1".into(),
            name: "DP-1".into(),
            index: 1,
            is_primary: true,
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
            work_area: Rect {
                x: 0.0,
                y: 32.0,
                width: 1920.0,
                height: 1048.0,
            },
            dpi_x: 144,
            dpi_y: 144,
            scale_factor: 1.5,
        };
        DisplayLayout {
            virtual_bounds: d.bounds,
            displays: vec![d],
        }
    }

    #[test]
    fn detects_wayland_even_when_xwayland_display_is_set() {
        assert_eq!(
            detect_session_kind(Some("wayland-0"), Some(":0"), Some("wayland")),
            SessionKind::Wayland
        );
        assert_eq!(
            detect_session_kind(Some("wayland-1"), Some(":1"), None),
            SessionKind::Wayland
        );
        assert_eq!(
            detect_session_kind(None, Some(":0"), Some("x11")),
            SessionKind::X11
        );
        assert_eq!(
            detect_session_kind(None, None, None),
            SessionKind::Headless
        );
        assert_eq!(
            detect_compositor(SessionKind::Wayland, Some("sig"), None, None, Some("GNOME")),
            LinuxCompositor::Hyprland
        );
        assert_eq!(
            detect_compositor(SessionKind::Wayland, None, None, Some("/run/niri.sock"), None),
            LinuxCompositor::Niri
        );
        assert_eq!(
            detect_compositor(SessionKind::Wayland, None, None, None, Some("KDE")),
            LinuxCompositor::Kde
        );
    }

    #[test]
    fn parses_hyprctl_monitors_and_clients() {
        let mon_json = r#"[
          {"name":"DP-1","width":3840,"height":2160,"x":0,"y":0,"scale":2.0,"transform":0,"focused":true,"disabled":false,"reserved":[0,36,0,0]},
          {"name":"HDMI-A-1","width":1920,"height":1080,"x":1920,"y":0,"scale":1.0,"transform":1,"focused":false,"disabled":false,"reserved":[0,0,0,0]}
        ]"#;
        let mons = parse_hyprctl_monitors(mon_json);
        assert_eq!(mons.len(), 2);
        assert_eq!(mons[0].bounds.width, 1920.0);
        assert_eq!(mons[0].bounds.height, 1080.0);
        assert_eq!(mons[0].work_area.y, 36.0);
        assert_eq!(mons[0].work_area.height, 1044.0);
        assert_eq!(mons[0].scale_factor, 2.0);
        assert!(mons[0].is_primary);
        // Rotated transform=1 swaps width/height
        assert_eq!(mons[1].bounds.width, 1080.0);
        assert_eq!(mons[1].bounds.height, 1920.0);

        let clients_json = r#"[
          {"address":"0x55a1","mapped":true,"hidden":false,"at":[10,40],"size":[900,700],"class":"firefox","title":"Docs","pid":4242,"focusHistoryID":0,"fullscreen":0,"floating":false},
          {"address":"0x55a2","mapped":true,"hidden":true,"at":[100,100],"size":[800,600],"class":"Alacritty","title":"Shell","pid":4243,"focusHistoryID":1,"fullscreen":1,"floating":false}
        ]"#;
        let layout = test_layout();
        let wins = parse_hyprctl_clients(clients_json, &layout, &|p| p == 4243);
        assert_eq!(wins.len(), 2);
        let ff = wins.iter().find(|w| w.pid == 4242).unwrap();
        assert!(ff.is_focused);
        assert!(!ff.is_elevated);
        assert_eq!(ff.window_id, 0x55a1);
        let term = wins.iter().find(|w| w.pid == 4243).unwrap();
        assert!(term.is_minimized);
        assert!(term.is_maximized);
        assert!(term.is_elevated);
    }

    #[test]
    fn parses_sway_outputs_and_tree() {
        let outputs_json = r#"[
          {"name":"eDP-1","active":true,"focused":true,"scale":1.5,"rect":{"x":0,"y":0,"width":1920,"height":1080}},
          {"name":"HDMI-1","active":false,"focused":false,"scale":1.0,"rect":{"x":1920,"y":0,"width":1920,"height":1080}}
        ]"#;
        let outs = parse_sway_outputs(outputs_json);
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].scale_factor, 1.5);
        assert!(outs[0].is_primary);

        let tree_json = r#"{
          "id":1,"type":"root","name":"root","nodes":[
            {"id":2,"type":"output","name":"__i3","nodes":[
              {"id":3,"type":"workspace","name":"__i3_scratch","floating_nodes":[
                {"id":99,"type":"floating_con","name":"Hidden","pid":500,"app_id":"foot","focused":false,"visible":false,"rect":{"x":0,"y":0,"width":600,"height":400}}
              ]}
            ]},
            {"id":4,"type":"output","name":"eDP-1","nodes":[
              {"id":5,"type":"workspace","name":"1","nodes":[
                {"id":42,"type":"con","name":"Code","pid":900,"app_id":"code","focused":true,"visible":true,"fullscreen_mode":0,"rect":{"x":0,"y":0,"width":1920,"height":1080}}
              ]}
            ]}
          ]
        }"#;
        let wins = parse_sway_tree_windows(tree_json, &test_layout(), &|_| false);
        assert_eq!(wins.len(), 2);
        let hidden = wins.iter().find(|w| w.window_id == 99).unwrap();
        assert!(hidden.is_minimized);
        let code = wins.iter().find(|w| w.window_id == 42).unwrap();
        assert!(code.is_focused);
        assert_eq!(code.class_name, "code");
    }

    #[test]
    fn parses_niri_outputs_and_windows() {
        let outs_json = r#"{
          "DP-1": {"logical": {"x": 0, "y": 0, "width": 2560, "height": 1440, "scale": 1.25}}
        }"#;
        let outs = parse_niri_outputs(outs_json);
        assert_eq!(outs.len(), 1);
        assert_eq!(outs[0].scale_factor, 1.25);

        let wins_json = r#"[
          {"id": 7, "title": "Waystone", "app_id": "waystone", "pid": 1234, "is_focused": true, "is_floating": false, "layout": {"window_size": [1280, 900]}}
        ]"#;
        let wins = parse_niri_windows(wins_json, &test_layout(), &|_| false);
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].window_id, 7);
        assert_eq!(wins[0].bounds.width, 1280.0);
        assert!(wins[0].is_focused);
    }

    #[test]
    fn parses_wlr_randr_and_kscreen_doctor_with_ansi() {
        let wlr = "\
DP-1 \"Dell Inc.\"
  Enabled: yes
  Modes:
    3840x2160 px, 60.000000 Hz (preferred, current)
  Position: 0,0
  Scale: 2.000000
";
        let d1 = parse_wlr_randr_text(wlr);
        assert_eq!(d1.len(), 1);
        assert_eq!(d1[0].bounds.width, 1920.0);
        assert_eq!(d1[0].bounds.height, 1080.0);
        assert_eq!(d1[0].scale_factor, 2.0);

        let kscreen = "\
\x1b[01;32mOutput: \x1b[0;0m1 DP-1 abc-123
\tenabled
\tpriority 1
\tGeometry: 0,0 2560x1440
\tScale: 1.25
";
        let d2 = parse_kscreen_doctor_text(kscreen);
        assert_eq!(d2.len(), 1);
        assert_eq!(d2[0].name, "DP-1");
        assert!(d2[0].is_primary);
        assert_eq!(d2[0].bounds.width, 2048.0);
        assert_eq!(d2[0].bounds.height, 1152.0);
        assert_eq!(d2[0].scale_factor, 1.25);
    }

    #[test]
    fn clamps_offscreen_x11_rect_and_crops_hidpi_desktop_rgba() {
        // Partially off left/top edge of 1920x1080 root
        let clamped = clamp_x11_capture_rect(-50.0, -20.0, 400.0, 300.0, 1920, 1080).unwrap();
        assert_eq!(clamped, (0, 0, 350, 280, 50.0, 20.0));
        // Completely off-screen -> None
        assert_eq!(clamp_x11_capture_rect(2000.0, 0.0, 100.0, 100.0, 1920, 1080), None);

        // 2x HiDPI desktop: logical 100x100, physical 200x200
        let mut rgba = vec![0u8; 200 * 200 * 4];
        // Paint pixel (20, 40) in physical coords (= logical (10, 20)) red
        let idx = (40 * 200 + 20) * 4;
        rgba[idx..idx + 4].copy_from_slice(&[255, 0, 0, 255]);
        let (cropped, cw, ch) = crop_desktop_rgba_to_bounds(
            &rgba,
            200,
            200,
            Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 },
            Rect { x: 10.0, y: 20.0, width: 30.0, height: 25.0 },
        )
        .unwrap();
        assert_eq!((cw, ch), (60, 50));
        assert_eq!(&cropped[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn parses_xft_dpi_and_proc_status_euid() {
        assert_eq!(parse_xft_dpi("Xft.dpi:\t144\nXcursor.size:\t24"), Some(144.0));
        assert_eq!(compute_x11_scale_factor(Some(144.0), None, None), 1.5);
        assert_eq!(compute_x11_scale_factor(None, Some("2"), None), 2.0);
        assert_eq!(parse_proc_status_euid("Name:\tsudo\nUid:\t1000\t0\t0\t0\n"), Some(0));
        assert_eq!(parse_proc_status_euid("Name:\tbash\nUid:\t1000\t1000\t1000\t1000\n"), Some(1000));
        assert_eq!(parse_hyprctl_cursorpos(r#"{"x": 640, "y": 480}"#), Some((640, 480)));
    }

    #[test]
    fn parses_wlrctl_cursor_desktop_portal_token_and_atspi_hints() {
        let wlr = "firefox: Waystone Docs\nalacritty: bash\n";
        let wins = parse_wlrctl_toplevel_list(wlr, &test_layout());
        assert_eq!(wins.len(), 2);
        assert_eq!(wins[0].class_name, "firefox");
        assert_eq!(wins[0].title, "Waystone Docs");
        assert!(wins[0].is_focused);
        assert!(!wins[1].is_focused);

        assert!(is_window_on_current_x11_desktop(Some(0), Some(0)));
        assert!(is_window_on_current_x11_desktop(Some(u32::MAX), Some(2)));
        assert!(!is_window_on_current_x11_desktop(Some(1), Some(0)));

        assert_eq!(normalize_x11_cursor_name("left_ptr").as_deref(), Some("arrow"));
        assert_eq!(normalize_x11_cursor_name("xterm").as_deref(), Some("ibeam"));
        assert_eq!(normalize_x11_cursor_name("hand2").as_deref(), Some("hand"));
        assert_eq!(normalize_x11_cursor_name("sb_h_double_arrow").as_deref(), Some("size_we"));

        let tok = portal_restore_token_path(Some("/tmp/xdg"), Some("/home/u")).unwrap();
        assert!(tok.ends_with("wayland_portal_token"));
        assert!(atspi_empty_tree_hint("code", "Code", "main.rs").contains("--force-renderer-accessibility"));
        assert!(atspi_empty_tree_hint("dolphin", "dolphin", "Home").contains("QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1"));
        assert!(atspi_empty_tree_hint("firefox", "Navigator", "Docs").contains("GNOME_ACCESSIBILITY=1"));
    }
}
