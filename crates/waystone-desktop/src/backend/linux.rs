#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use x11rb::connection::Connection as X11Connection;
use x11rb::protocol::composite::{self, ConnectionExt as CompositeExt};
use x11rb::protocol::randr::ConnectionExt as RandrExt;
use x11rb::protocol::shape;
use x11rb::protocol::xfixes::ConnectionExt as XfixesExt;
use x11rb::protocol::xproto::{
    self, AtomEnum, ConfigureWindowAux, ConnectionExt as XprotoExt, CreateGCAux, CreateWindowAux,
    ImageFormat as X11ImageFormat, InputFocus, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as XtestExt;
use x11rb::rust_connection::RustConnection;
use zbus::blocking::Connection as DbusConnection;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value as ZValue};

use crate::atspi_core::{
    enumerate_atspi_windows, role_name_from_id, walk_atspi_app_ext, AtspiNodeInfo, AtspiSource,
    ObjRef,
};
use crate::backend::{
    AnnotateAction, AnnotateParams, CaptureScreenParams, ClickParams, DesktopConfig, DragParams,
    ElementAtPointParams, FocusWindowParams, FocusedElementParams, GetStateParams, HoverParams,
    MoveWindowParams, PressKeyParams, QueryParams, QueryResult, ScreenCapture, ScrollParams,
    SecondaryActionParams, SetValueParams, TypeTextParams,
};
use crate::image_enc::{
    capture_slice_to_encoded_image_with_som, patch_cell_matches, ImageFormat, SomOverlayContext,
    DEFAULT_MAX_IMAGE_BYTES, MIN_SCREENSHOT_DIM,
};
use crate::keys::{
    format_dotool_key_spec, format_ydotool_key_args, parse_key_spec, to_x11_keysym,
    to_x11_keysym_code, KeyCode, Modifier,
};
use crate::linux_support::{
    atspi_empty_tree_hint, clamp_x11_capture_rect, compute_x11_scale_factor,
    crop_desktop_rgba_to_bounds, detect_compositor, detect_session_kind,
    is_window_on_current_x11_desktop, merge_linux_windows, normalize_x11_cursor_name,
    parse_hyprctl_clients, parse_hyprctl_cursorpos, parse_hyprctl_monitors,
    parse_kscreen_doctor_text, parse_niri_outputs, parse_niri_windows, parse_proc_status_euid,
    parse_sway_outputs, parse_sway_tree_windows, parse_wlr_randr_text, parse_wlrctl_toplevel_list,
    parse_xft_dpi, portal_restore_token_path, LinuxCompositor, SessionKind,
};
use crate::model::{
    compute_ax_delta_summary, compute_ax_diff_tree, format_element_line, hash_tree_text,
    ActionReceipt, AppInfo, AppSnapshot, CoordSpace, DeliveryStatus, DesktopError, DisplayInfo,
    DisplayLayout, ElementAtPointResult, ElementRecord, FocusedElementResult, ImageMeta, Rect,
    TextLimit, WindowInfo,
};
use crate::overlay_render::{parse_color_bgra, render_annotations, ResolvedAnnotation};
use crate::safety;
use crate::session::{
    resolve_point_to_screen, resolve_region_to_local_pixels, CachedAppState, SessionStore,
    MAX_CACHED_APPS, SNAPSHOT_TTL,
};

type AtspiWindowObjs = HashMap<i64, (Instant, HashMap<String, ObjRef>)>;
static ATSPI_OBJS: OnceLock<Mutex<AtspiWindowObjs>> = OnceLock::new();
static ATSPI_WINDOW_FRAMES: OnceLock<Mutex<HashMap<i64, ObjRef>>> = OnceLock::new();
static OVERLAY_GEN: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static TLS_ATSPI: RefCell<Option<DbusAtspiSource>> = const { RefCell::new(None) };
}

fn store_atspi_window_frames(frames: HashMap<i64, ObjRef>) {
    if frames.is_empty() {
        return;
    }
    if let Ok(mut map) = ATSPI_WINDOW_FRAMES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        for (wid, obj) in frames {
            map.insert(wid, obj);
        }
        if map.len() > 256 {
            let excess = map.len() - 256;
            let keys: Vec<i64> = map.keys().take(excess).copied().collect();
            for k in keys {
                map.remove(&k);
            }
        }
    }
}

fn lookup_atspi_window_frame(window_id: i64) -> Option<ObjRef> {
    ATSPI_WINDOW_FRAMES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|m| m.get(&window_id).cloned())
}

fn store_atspi_objs(window_id: i64, objs: HashMap<String, ObjRef>) {
    let now = Instant::now();
    if let Ok(mut map) = ATSPI_OBJS.get_or_init(|| Mutex::new(HashMap::new())).lock() {
        map.retain(|_, (ts, _)| now.saturating_duration_since(*ts) <= SNAPSHOT_TTL);
        map.insert(window_id, (now, objs));
        while map.len() > MAX_CACHED_APPS {
            if let Some(&oldest) = map
                .iter()
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(wid, _)| wid)
            {
                map.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

fn lookup_atspi_obj(window_id: i64, element_id: &str) -> Option<ObjRef> {
    ATSPI_OBJS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|m| m.get(&window_id).and_then(|(_, objs)| objs.get(element_id).cloned()))
}

fn remove_atspi_window(window_id: i64) {
    if let Ok(mut map) = ATSPI_OBJS.get_or_init(|| Mutex::new(HashMap::new())).lock() {
        map.remove(&window_id);
    }
}

fn is_process_root(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    parse_proc_status_euid(&status) == Some(0)
}

fn check_sensitive_linux(
    pid: u32,
    app_or_class: &str,
    title: &str,
    cfg: &DesktopConfig,
    is_capture: bool,
) -> Result<(), DesktopError> {
    let exe = read_proc_exe(pid);
    if cfg.safety_mode.is_active()
        && (safety::is_sensitive_app_denylist(&exe, title, &cfg.sensitive_app_denylist)
            || safety::is_sensitive_app_denylist(app_or_class, title, &cfg.sensitive_app_denylist))
    {
        let kind = if is_capture { "Capture" } else { "Input" };
        return Err(DesktopError::perm_denied(format!(
            "[SafetyGate] {kind} blocked for sensitive credential/security application."
        )));
    }
    if !cfg.allowed_apps.is_empty()
        && !safety::is_app_allowed(&exe, title, &cfg.allowed_apps)
        && !safety::is_app_allowed(app_or_class, title, &cfg.allowed_apps)
    {
        return Err(DesktopError::perm_denied(format!(
            "[SafetyGate] Access blocked: `{}` is not in WAYSTONE_DESKTOP_ALLOWED_APPS ({}).",
            if !exe.is_empty() { &exe } else { app_or_class },
            cfg.allowed_apps.join(", ")
        )));
    }
    Ok(())
}

fn run_cli_tool(cmd: &str, args: &[&str]) -> Result<(), DesktopError> {
    let status = Command::new(cmd).args(args).status().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            DesktopError::not_supported(format!("`{cmd}` is not installed"))
        } else {
            DesktopError::action_failed(format!("Failed to execute `{cmd}`: {e}"))
        }
    })?;
    if !status.success() {
        return Err(DesktopError::action_failed(format!(
            "`{cmd}` exited with status {status}"
        )));
    }
    Ok(())
}

fn run_cli_tool_stdin(cmd: &str, args: &[&str], stdin_data: &str) -> Result<(), DesktopError> {
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                DesktopError::not_supported(format!("`{cmd}` is not installed"))
            } else {
                DesktopError::action_failed(format!("Failed to spawn `{cmd}`: {e}"))
            }
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_data.as_bytes()).map_err(|e| {
            DesktopError::action_failed(format!("Failed writing stdin to `{cmd}`: {e}"))
        })?;
    }
    let status = child
        .wait()
        .map_err(|e| DesktopError::action_failed(format!("Failed waiting for `{cmd}`: {e}")))?;
    if !status.success() {
        return Err(DesktopError::action_failed(format!(
            "`{cmd}` exited with status {status}"
        )));
    }
    Ok(())
}

fn run_cli_output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn check_window_alive(app: &str, window_id: i64) -> Result<(), DesktopError> {
    ensure_display_session()?;
    let _ = resolve_live_window(Some(window_id), app)?;
    Ok(())
}

fn current_session_kind() -> SessionKind {
    let wl = std::env::var("WAYLAND_DISPLAY").ok();
    let x11 = std::env::var("DISPLAY").ok();
    let xdg = std::env::var("XDG_SESSION_TYPE").ok();
    detect_session_kind(wl.as_deref(), x11.as_deref(), xdg.as_deref())
}

fn current_compositor() -> LinuxCompositor {
    let session = current_session_kind();
    let hypr = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let sway = std::env::var("SWAYSOCK").ok();
    let niri = std::env::var("NIRI_SOCKET").ok();
    let desk = std::env::var("XDG_CURRENT_DESKTOP").ok();
    detect_compositor(
        session,
        hypr.as_deref(),
        sway.as_deref(),
        niri.as_deref(),
        desk.as_deref(),
    )
}

fn ensure_display_session() -> Result<(), DesktopError> {
    if current_session_kind() == SessionKind::Headless {
        return Err(DesktopError::state_unavailable(
            "No graphical desktop session detected (DISPLAY and WAYLAND_DISPLAY are unset).",
        ));
    }
    Ok(())
}

fn has_x11() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

fn has_wayland() -> bool {
    current_session_kind() == SessionKind::Wayland
}

fn is_wayland_session() -> bool {
    current_session_kind() == SessionKind::Wayland
}

fn read_proc_start_time(pid: u32) -> Option<u64> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = raw.rfind(')')?;
    let rest = raw.get(rparen + 2..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    fields.get(19)?.parse::<u64>().ok()
}

fn read_proc_exe(pid: u32) -> String {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

fn read_proc_comm(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn x11_connect() -> Result<(RustConnection, usize), DesktopError> {
    RustConnection::connect(None)
        .map_err(|e| DesktopError::state_unavailable(format!("X11 connect failed: {e}")))
}

fn intern_atom(conn: &RustConnection, name: &str) -> Result<u32, DesktopError> {
    conn.intern_atom(false, name.as_bytes())
        .map_err(|e| DesktopError::action_failed(format!("X11 intern_atom failed: {e}")))?
        .reply()
        .map(|r| r.atom)
        .map_err(|e| DesktopError::action_failed(format!("X11 intern_atom reply failed: {e}")))
}

fn get_prop_u32_vec(conn: &RustConnection, win: u32, atom: u32, ty: u32) -> Vec<u32> {
    let Ok(cookie) = conn.get_property(false, win, atom, ty, 0, 1024) else {
        return Vec::new();
    };
    let Ok(reply) = cookie.reply() else {
        return Vec::new();
    };
    reply
        .value32()
        .map(|it| it.collect())
        .unwrap_or_default()
}

fn get_prop_string(conn: &RustConnection, win: u32, atom: u32, ty: u32) -> Option<String> {
    let cookie = conn.get_property(false, win, atom, ty, 0, 1024).ok()?;
    let reply = cookie.reply().ok()?;
    if reply.value.is_empty() {
        return None;
    }
    let s = String::from_utf8_lossy(&reply.value)
        .trim_end_matches('\0')
        .to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn gnome_mutter_list_displays() -> Vec<DisplayInfo> {
    type DbusProps = HashMap<String, OwnedValue>;
    type MonitorMode = (String, i32, i32, f64, f64, Vec<f64>, DbusProps);
    type MonitorSpec = (String, String, String, String);
    type PhysicalMonitor = (MonitorSpec, Vec<MonitorMode>, DbusProps);
    type LogicalMonitor = (i32, i32, f64, u32, bool, Vec<MonitorSpec>, DbusProps);
    type DisplayCurrentState = (u32, Vec<PhysicalMonitor>, Vec<LogicalMonitor>, DbusProps);

    let Ok(conn) = DbusConnection::session() else {
        return Vec::new();
    };
    let Ok(reply) = conn.call_method(
        Some("org.gnome.Mutter.DisplayConfig"),
        "/org/gnome/Mutter/DisplayConfig",
        Some("org.gnome.Mutter.DisplayConfig"),
        "GetCurrentState",
        &(),
    ) else {
        return Vec::new();
    };
    let Ok((_, phys_mons, log_mons, _)): Result<DisplayCurrentState, _> = reply.body().deserialize()
    else {
        return Vec::new();
    };

    let mut mode_by_conn: HashMap<String, (f64, f64)> = HashMap::new();
    for ((connector, _, _, _), modes, _) in phys_mons {
        let cur = modes
            .iter()
            .find(|(_, _, _, _, _, _, props)| {
                props
                    .get("is-current")
                    .and_then(|v| bool::try_from(v.clone()).ok())
                    .unwrap_or(false)
            })
            .or_else(|| modes.first());
        if let Some((_, pw, ph, _, _, _, _)) = cur {
            if *pw > 0 && *ph > 0 {
                mode_by_conn.insert(connector, (*pw as f64, *ph as f64));
            }
        }
    }

    let mut out = Vec::new();
    for (x, y, scale, transform, is_primary, specs, _) in log_mons {
        let connector = specs
            .first()
            .map(|s| s.0.clone())
            .unwrap_or_else(|| format!("gnome-{}", out.len() + 1));
        let Some((raw_w, raw_h)) = mode_by_conn.get(&connector).copied() else {
            continue;
        };
        let rotated = matches!(transform, 1 | 3 | 5 | 7);
        let (pw, ph) = if rotated {
            (raw_h, raw_w)
        } else {
            (raw_w, raw_h)
        };
        let s = if scale.is_finite() && scale > 0.1 {
            scale
        } else {
            1.0
        };
        let bounds = Rect {
            x: x as f64,
            y: y as f64,
            width: (pw / s).round().max(1.0),
            height: (ph / s).round().max(1.0),
        };
        let dpi = (96.0 * s).round() as u32;
        out.push(DisplayInfo {
            id: format!("display-{}", out.len() + 1),
            name: connector,
            index: out.len() + 1,
            is_primary,
            bounds,
            work_area: bounds,
            dpi_x: dpi,
            dpi_y: dpi,
            scale_factor: s,
        });
    }
    if !out.is_empty() && !out.iter().any(|d| d.is_primary) {
        out[0].is_primary = true;
    }
    out
}

fn wayland_list_displays() -> Vec<DisplayInfo> {
    let comp = current_compositor();
    match comp {
        LinuxCompositor::Hyprland => {
            if let Some(s) = run_cli_output("hyprctl", &["monitors", "-j"]) {
                let d = parse_hyprctl_monitors(&s);
                if !d.is_empty() {
                    return d;
                }
            }
        }
        LinuxCompositor::Sway => {
            if let Some(s) = run_cli_output("swaymsg", &["-t", "get_outputs"]) {
                let d = parse_sway_outputs(&s);
                if !d.is_empty() {
                    return d;
                }
            }
        }
        LinuxCompositor::Niri => {
            if let Some(s) = run_cli_output("niri", &["msg", "-j", "outputs"]) {
                let d = parse_niri_outputs(&s);
                if !d.is_empty() {
                    return d;
                }
            }
        }
        LinuxCompositor::Gnome => {
            let d = gnome_mutter_list_displays();
            if !d.is_empty() {
                return d;
            }
        }
        LinuxCompositor::Kde => {
            if let Some(s) = run_cli_output("kscreen-doctor", &["-o"]) {
                let d = parse_kscreen_doctor_text(&s);
                if !d.is_empty() {
                    return d;
                }
            }
        }
        _ => {}
    }

    if let Some(s) = run_cli_output("wlr-randr", &[]) {
        let d = parse_wlr_randr_text(&s);
        if !d.is_empty() {
            return d;
        }
    }
    if comp != LinuxCompositor::Gnome {
        let d = gnome_mutter_list_displays();
        if !d.is_empty() {
            return d;
        }
    }
    if comp != LinuxCompositor::Kde {
        if let Some(s) = run_cli_output("kscreen-doctor", &["-o"]) {
            let d = parse_kscreen_doctor_text(&s);
            if !d.is_empty() {
                return d;
            }
        }
    }
    Vec::new()
}

fn intersect_rect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    if x1 - x0 >= 32.0 && y1 - y0 >= 32.0 {
        Some(Rect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    } else {
        None
    }
}

pub fn list_displays() -> Result<DisplayLayout, DesktopError> {
    ensure_display_session()?;
    let mut displays = Vec::new();

    if is_wayland_session() {
        displays = wayland_list_displays();
    }

    if displays.is_empty() && has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            let root = conn.setup().roots[screen_num].root;
            let xft_dpi = get_prop_string(
                &conn,
                root,
                AtomEnum::RESOURCE_MANAGER.into(),
                AtomEnum::STRING.into(),
            )
            .and_then(|s| parse_xft_dpi(&s));
            let gdk_scale = std::env::var("GDK_SCALE").ok();
            let qt_scale = std::env::var("QT_SCALE_FACTOR").ok();
            let scale_factor =
                compute_x11_scale_factor(xft_dpi, gdk_scale.as_deref(), qt_scale.as_deref());
            let dpi = (96.0 * scale_factor).round() as u32;
            let net_workarea = intern_atom(&conn, "_NET_WORKAREA")
                .ok()
                .map(|a| get_prop_u32_vec(&conn, root, a, AtomEnum::CARDINAL.into()))
                .filter(|v| v.len() >= 4)
                .map(|v| Rect {
                    x: v[0] as f64,
                    y: v[1] as f64,
                    width: v[2] as f64,
                    height: v[3] as f64,
                });

            let primary_out = conn
                .randr_get_output_primary(root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| r.output)
                .unwrap_or(0);
            if let Ok(res_c) = conn.randr_get_screen_resources_current(root) {
                if let Ok(res) = res_c.reply() {
                    for &out in &res.outputs {
                        if let Ok(info_c) = conn.randr_get_output_info(out, res.config_timestamp) {
                            if let Ok(info) = info_c.reply() {
                                if info.crtc != 0 {
                                    if let Ok(crtc_c) =
                                        conn.randr_get_crtc_info(info.crtc, res.config_timestamp)
                                    {
                                        if let Ok(crtc) = crtc_c.reply() {
                                            if crtc.width > 0 && crtc.height > 0 {
                                                let name = String::from_utf8_lossy(&info.name)
                                                    .into_owned();
                                                let rect = Rect {
                                                    x: crtc.x as f64,
                                                    y: crtc.y as f64,
                                                    width: crtc.width as f64,
                                                    height: crtc.height as f64,
                                                };
                                                let work_area = net_workarea
                                                    .and_then(|wa| intersect_rect(rect, wa))
                                                    .unwrap_or(rect);
                                                displays.push(DisplayInfo {
                                                    id: format!("display-{}", displays.len() + 1),
                                                    name,
                                                    index: displays.len() + 1,
                                                    is_primary: out == primary_out,
                                                    bounds: rect,
                                                    work_area,
                                                    dpi_x: dpi,
                                                    dpi_y: dpi,
                                                    scale_factor,
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if displays.is_empty() {
                let scr = &conn.setup().roots[screen_num];
                let rect = Rect {
                    x: 0.0,
                    y: 0.0,
                    width: scr.width_in_pixels as f64,
                    height: scr.height_in_pixels as f64,
                };
                let work_area = net_workarea
                    .and_then(|wa| intersect_rect(rect, wa))
                    .unwrap_or(rect);
                displays.push(DisplayInfo {
                    id: "display-1".into(),
                    name: "X11-root".into(),
                    index: 1,
                    is_primary: true,
                    bounds: rect,
                    work_area,
                    dpi_x: dpi,
                    dpi_y: dpi,
                    scale_factor,
                });
            }
        }
    }

    if displays.is_empty() {
        if let Ok(out) = Command::new("xrandr").arg("--query").output() {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                for line in stdout.lines() {
                    if !line.contains(" connected") {
                        continue;
                    }
                    let mut parts = line.split_whitespace();
                    let name = parts.next().unwrap_or("display").to_string();
                    let is_primary = line.contains(" primary ");
                    for tok in parts {
                        if let Some((wh, xy)) = tok.split_once('+') {
                            if let (Some((w_s, h_s)), Some((x_s, y_s))) =
                                (wh.split_once('x'), xy.split_once('+'))
                            {
                                if let (Ok(w), Ok(h), Ok(x), Ok(y)) = (
                                    w_s.parse::<f64>(),
                                    h_s.parse::<f64>(),
                                    x_s.parse::<f64>(),
                                    y_s.parse::<f64>(),
                                ) {
                                    let rect = Rect {
                                        x,
                                        y,
                                        width: w,
                                        height: h,
                                    };
                                    displays.push(DisplayInfo {
                                        id: format!("display-{}", displays.len() + 1),
                                        name: name.clone(),
                                        index: displays.len() + 1,
                                        is_primary,
                                        bounds: rect,
                                        work_area: rect,
                                        dpi_x: 96,
                                        dpi_y: 96,
                                        scale_factor: 1.0,
                                    });
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if displays.is_empty() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        displays.push(DisplayInfo {
            id: "display-1".into(),
            name: if has_wayland() {
                "wayland-default".into()
            } else {
                "default".into()
            },
            index: 1,
            is_primary: true,
            bounds: rect,
            work_area: rect,
            dpi_x: 96,
            dpi_y: 96,
            scale_factor: 1.0,
        });
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for d in &displays {
        min_x = min_x.min(d.bounds.x);
        min_y = min_y.min(d.bounds.y);
        max_x = max_x.max(d.bounds.x + d.bounds.width);
        max_y = max_y.max(d.bounds.y + d.bounds.height);
    }

    Ok(DisplayLayout {
        displays,
        virtual_bounds: Rect {
            x: min_x,
            y: min_y,
            width: (max_x - min_x).max(1.0),
            height: (max_y - min_y).max(1.0),
        },
    })
}

fn resolve_display_id<'a>(
    layout: &'a DisplayLayout,
    query: &str,
) -> Result<&'a DisplayInfo, DesktopError> {
    let q = query.trim().to_ascii_lowercase();
    if q == "primary" {
        return layout
            .displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| layout.displays.first())
            .ok_or_else(|| DesktopError::state_unavailable("No active displays found"));
    }
    layout
        .displays
        .iter()
        .find(|d| d.id.eq_ignore_ascii_case(&q) || d.name.eq_ignore_ascii_case(&q))
        .ok_or_else(|| {
            let avail: Vec<&str> = layout.displays.iter().map(|d| d.id.as_str()).collect();
            DesktopError::invalid_args(format!(
                "Display `{}` not found. Available displays: {}",
                crate::model::sanitize_error_token(query),
                avail.join(", ")
            ))
        })
}

fn assign_display_info(bounds: Rect, layout: &DisplayLayout) -> (Option<String>, Option<f64>) {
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

fn x11_list_windows(layout: &DisplayLayout) -> Result<Vec<WindowInfo>, DesktopError> {
    let (conn, screen_num) = x11_connect()?;
    let root = conn.setup().roots[screen_num].root;

    let atom_stacking = intern_atom(&conn, "_NET_CLIENT_LIST_STACKING")?;
    let atom_client_list = intern_atom(&conn, "_NET_CLIENT_LIST")?;
    let atom_active = intern_atom(&conn, "_NET_ACTIVE_WINDOW")?;
    let atom_pid = intern_atom(&conn, "_NET_WM_PID")?;
    let atom_net_name = intern_atom(&conn, "_NET_WM_NAME")?;
    let atom_utf8 = intern_atom(&conn, "UTF8_STRING")?;
    let atom_wm_state = intern_atom(&conn, "_NET_WM_STATE").ok();
    let atom_hidden = intern_atom(&conn, "_NET_WM_STATE_HIDDEN").ok();
    let atom_max_v = intern_atom(&conn, "_NET_WM_STATE_MAXIMIZED_VERT").ok();
    let atom_max_h = intern_atom(&conn, "_NET_WM_STATE_MAXIMIZED_HORZ").ok();
    let atom_fullscreen = intern_atom(&conn, "_NET_WM_STATE_FULLSCREEN").ok();
    let atom_win_type = intern_atom(&conn, "_NET_WM_WINDOW_TYPE").ok();
    let atom_current_desktop = intern_atom(&conn, "_NET_CURRENT_DESKTOP").ok();
    let atom_wm_desktop = intern_atom(&conn, "_NET_WM_DESKTOP").ok();
    let current_desktop = atom_current_desktop.and_then(|a| {
        get_prop_u32_vec(&conn, root, a, AtomEnum::CARDINAL.into())
            .first()
            .copied()
    });
    let popup_type_atoms: Vec<u32> = [
        "_NET_WM_WINDOW_TYPE_DIALOG",
        "_NET_WM_WINDOW_TYPE_UTILITY",
        "_NET_WM_WINDOW_TYPE_MENU",
        "_NET_WM_WINDOW_TYPE_POPUP_MENU",
        "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU",
    ]
    .iter()
    .filter_map(|name| intern_atom(&conn, name).ok())
    .collect();

    // Prefer _NET_CLIENT_LIST_STACKING (bottom-to-top Z-order) so `.rev()` gives exact topmost hit.
    let mut wins_ids = get_prop_u32_vec(&conn, root, atom_stacking, AtomEnum::WINDOW.into());
    if wins_ids.is_empty() {
        wins_ids = get_prop_u32_vec(&conn, root, atom_client_list, AtomEnum::WINDOW.into());
    }
    if wins_ids.is_empty() {
        if let Some(tree) = conn.query_tree(root).ok().and_then(|c| c.reply().ok()) {
            wins_ids = tree.children;
        }
    }
    let active_id = get_prop_u32_vec(&conn, root, atom_active, AtomEnum::WINDOW.into())
        .first()
        .copied()
        .unwrap_or(0);

    let mut out = Vec::new();
    for wid in wins_ids {
        let Ok(geom_c) = conn.get_geometry(wid) else {
            continue;
        };
        let Ok(geom) = geom_c.reply() else {
            continue;
        };
        if geom.width < 24 || geom.height < 24 {
            continue;
        }
        let (ax, ay) = conn
            .translate_coordinates(wid, root, 0, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| (r.dst_x as f64, r.dst_y as f64))
            .unwrap_or((geom.x as f64, geom.y as f64));
        let pid = get_prop_u32_vec(&conn, wid, atom_pid, AtomEnum::CARDINAL.into())
            .first()
            .copied()
            .unwrap_or(0);
        let title = get_prop_string(&conn, wid, atom_net_name, atom_utf8)
            .or_else(|| get_prop_string(&conn, wid, AtomEnum::WM_NAME.into(), AtomEnum::STRING.into()))
            .unwrap_or_default();
        let class_name =
            get_prop_string(&conn, wid, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())
                .map(|raw| raw.replace('\0', " ").trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| read_proc_exe(pid));
        let states = atom_wm_state
            .map(|a| get_prop_u32_vec(&conn, wid, a, AtomEnum::ATOM.into()))
            .unwrap_or_default();
        let win_desktop = atom_wm_desktop.and_then(|a| {
            get_prop_u32_vec(&conn, wid, a, AtomEnum::CARDINAL.into())
                .first()
                .copied()
        });
        let on_other_desktop = !is_window_on_current_x11_desktop(win_desktop, current_desktop);
        let is_minimized = atom_hidden.is_some_and(|a| states.contains(&a)) || on_other_desktop;
        let is_maximized = (atom_max_v.is_some_and(|a| states.contains(&a))
            && atom_max_h.is_some_and(|a| states.contains(&a)))
            || atom_fullscreen.is_some_and(|a| states.contains(&a));
        let wtypes = atom_win_type
            .map(|a| get_prop_u32_vec(&conn, wid, a, AtomEnum::ATOM.into()))
            .unwrap_or_default();
        let has_transient = !get_prop_u32_vec(
            &conn,
            wid,
            AtomEnum::WM_TRANSIENT_FOR.into(),
            AtomEnum::WINDOW.into(),
        )
        .is_empty();
        let is_popup = has_transient || wtypes.iter().any(|t| popup_type_atoms.contains(t));
        let bounds = Rect {
            x: ax,
            y: ay,
            width: geom.width as f64,
            height: geom.height as f64,
        };
        let (display_id, scale_factor) = assign_display_info(bounds, layout);
        out.push(WindowInfo {
            window_id: wid as i64,
            pid,
            title,
            class_name,
            bounds,
            is_focused: wid == active_id,
            is_minimized,
            is_maximized,
            is_popup,
            is_elevated: is_process_root(pid),
            display_id,
            scale_factor,
        });
    }
    Ok(out)
}

fn wayland_list_windows(layout: &DisplayLayout) -> Vec<WindowInfo> {
    let comp = current_compositor();
    match comp {
        LinuxCompositor::Hyprland => {
            if let Some(s) = run_cli_output("hyprctl", &["clients", "-j"]) {
                let w = parse_hyprctl_clients(&s, layout, &is_process_root);
                if !w.is_empty() {
                    return w;
                }
            }
        }
        LinuxCompositor::Sway => {
            if let Some(s) = run_cli_output("swaymsg", &["-t", "get_tree"]) {
                let w = parse_sway_tree_windows(&s, layout, &is_process_root);
                if !w.is_empty() {
                    return w;
                }
            }
        }
        LinuxCompositor::Niri => {
            if let Some(s) = run_cli_output("niri", &["msg", "-j", "windows"]) {
                let w = parse_niri_windows(&s, layout, &is_process_root);
                if !w.is_empty() {
                    return w;
                }
            }
        }
        _ => {}
    }

    // Universal pure-Rust Wayland window discovery via AT-SPI2 (GNOME, KDE, COSMIC, labwc).
    if let Ok((wins, frames)) = with_atspi_source(|src| {
        Ok(enumerate_atspi_windows(
            src,
            layout,
            &read_proc_exe,
            &is_process_root,
        ))
    }) {
        store_atspi_window_frames(frames);
        if !wins.is_empty() {
            return wins;
        }
    }
    // wlroots foreign-toplevel fallback (labwc, Wayfire, River, Raspberry Pi OS Wayland).
    if let Some(s) = run_cli_output("wlrctl", &["toplevel", "list"]) {
        let w = parse_wlrctl_toplevel_list(&s, layout);
        if !w.is_empty() {
            return w;
        }
    }
    Vec::new()
}

fn parse_wmctrl_windows() -> Result<Vec<WindowInfo>, DesktopError> {
    let layout = list_displays()?;
    if is_wayland_session() {
        let wl_wins = wayland_list_windows(&layout);
        if !wl_wins.is_empty() {
            if has_x11() {
                if let Ok(x_wins) = x11_list_windows(&layout) {
                    return Ok(merge_linux_windows(wl_wins, x_wins));
                }
            }
            return Ok(wl_wins);
        }
    }
    if has_x11() {
        if let Ok(wins) = x11_list_windows(&layout) {
            if !wins.is_empty() {
                return Ok(wins);
            }
        }
    }
    // Last-resort pure-Rust AT-SPI2 enumeration (works even without wmctrl or X11 EWMH).
    if !is_wayland_session() {
        if let Ok((wins, frames)) = with_atspi_source(|src| {
            Ok(enumerate_atspi_windows(
                src,
                &layout,
                &read_proc_exe,
                &is_process_root,
            ))
        }) {
            store_atspi_window_frames(frames);
            if !wins.is_empty() {
                return Ok(wins);
            }
        }
    }
    let out = Command::new("wmctrl")
        .args(["-l", "-p", "-G"])
        .output()
        .map_err(|_| {
            DesktopError::not_supported(
                "No Wayland compositor IPC, AT-SPI2, X11 connection, or `wmctrl` available for window enumeration on Linux",
            )
        })?;
    if !out.status.success() {
        return Err(DesktopError::state_unavailable("wmctrl -l -p -G failed"));
    }
    let active = active_window_id();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut wins = Vec::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 8 {
            continue;
        }
        let wid = i64::from_str_radix(parts[0].trim_start_matches("0x"), 16).unwrap_or(0);
        let pid = parts[2].parse::<u32>().unwrap_or(0);
        let x = parts[3].parse::<f64>().unwrap_or(0.0);
        let y = parts[4].parse::<f64>().unwrap_or(0.0);
        let width = parts[5].parse::<f64>().unwrap_or(0.0);
        let height = parts[6].parse::<f64>().unwrap_or(0.0);
        let title = parts[8..].join(" ");
        let bounds = Rect {
            x,
            y,
            width,
            height,
        };
        let (display_id, scale_factor) = assign_display_info(bounds, &layout);
        wins.push(WindowInfo {
            window_id: wid,
            pid,
            title,
            class_name: read_proc_exe(pid),
            bounds,
            is_focused: active == Some(wid),
            is_minimized: false,
            is_maximized: false,
            is_popup: false,
            is_elevated: is_process_root(pid),
            display_id,
            scale_factor,
        });
    }
    Ok(wins)
}

fn active_window_id() -> Option<i64> {
    if is_wayland_session() {
        if let Ok(layout) = list_displays() {
            if let Some(w) = wayland_list_windows(&layout).into_iter().find(|w| w.is_focused) {
                return Some(w.window_id);
            }
        }
    }
    if has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            let root = conn.setup().roots[screen_num].root;
            if let Ok(atom) = intern_atom(&conn, "_NET_ACTIVE_WINDOW") {
                if let Some(&wid) = get_prop_u32_vec(&conn, root, atom, AtomEnum::WINDOW.into()).first() {
                    if wid != 0 {
                        return Some(wid as i64);
                    }
                }
            }
        }
    }
    let out = Command::new("xdotool").arg("getactivewindow").output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse::<i64>().ok()
}

fn resolve_live_window(window_id: Option<i64>, app: &str) -> Result<WindowInfo, DesktopError> {
    let wins = parse_wmctrl_windows()?;
    if let Some(wid) = window_id {
        return wins.into_iter().find(|w| w.window_id == wid).ok_or_else(|| {
            DesktopError::stale(format!(
                "Window ID {wid} not found. Call `list_apps` or `list_windows` to get valid window IDs."
            ))
        });
    }
    let mut pid_meta: HashMap<u32, (String, String)> = HashMap::new();
    let mut matched: Vec<(u8, WindowInfo)> = wins
        .into_iter()
        .filter_map(|w| {
            let (exe, comm) = pid_meta
                .entry(w.pid)
                .or_insert_with(|| (read_proc_exe(w.pid), read_proc_comm(w.pid)));
            let rank = crate::backend::common::match_linux_app_query(
                app,
                &w.title,
                &w.class_name,
                exe,
                comm,
                w.pid,
            )?;
            Some((rank, w))
        })
        .collect();
    if matched.is_empty() {
        return Err(DesktopError::app_not_found(format!(
            "No visible windows matched `{}` (matches executable name, WM_CLASS, PID, or window title). Call `list_apps` to see running windows.",
            crate::model::sanitize_error_token(app)
        )));
    }
    matched.sort_by_key(|(rank, w)| std::cmp::Reverse((*rank, w.is_focused as u8)));
    Ok(matched.remove(0).1)
}

struct CachedAtspiItem {
    name: String,
    description: String,
    role: u32,
    states: Vec<u32>,
    interfaces: Vec<String>,
}

type RawAtspiCacheItem = (
    (String, OwnedObjectPath), // obj
    (String, OwnedObjectPath), // app
    (String, OwnedObjectPath), // parent
    i32,                       // index_in_parent
    i32,                       // child_count
    Vec<String>,               // interfaces
    String,                    // name
    u32,                       // role
    String,                    // description
    Vec<u32>,                  // states
);

type LegacyRawAtspiCacheItem = (
    (String, OwnedObjectPath),      // obj
    (String, OwnedObjectPath),      // app
    (String, OwnedObjectPath),      // parent
    Vec<(String, OwnedObjectPath)>, // children
    Vec<String>,                    // interfaces
    String,                         // name
    u32,                            // role
    String,                         // description
    Vec<u32>,                       // states
);

struct DbusAtspiSource {
    conn: DbusConnection,
    pid_cache: HashMap<String, Option<u32>>,
    item_cache: HashMap<ObjRef, CachedAtspiItem>,
    children_cache: HashMap<ObjRef, Vec<ObjRef>>,
}

/// Runs an AT-SPI2 operation using a thread-local cached D-Bus connection with automatic
/// reconnect on transport error and fresh per-call tree caches.
fn with_atspi_source<T, F>(mut f: F) -> Result<T, String>
where
    F: FnMut(&mut DbusAtspiSource) -> Result<T, String>,
{
    TLS_ATSPI.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(DbusAtspiSource::connect()?);
        }
        if let Some(src) = slot.as_mut() {
            src.clear_caches();
            match f(src) {
                Ok(v) => return Ok(v),
                Err(_) => {
                    // Reconnect once in case the AT-SPI2 bus restarted or timed out.
                    *slot = None;
                }
            }
        }
        let mut fresh = DbusAtspiSource::connect()?;
        let res = f(&mut fresh);
        if res.is_ok() {
            *slot = Some(fresh);
        }
        res
    })
}

impl DbusAtspiSource {
    fn connect() -> Result<Self, String> {
        let session = DbusConnection::session().map_err(|e| format!("DBus session failed: {e}"))?;
        let _ = session.call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &("org.a11y.Status", "IsEnabled", ZValue::from(true)),
        );
        let bus_addr: String = session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            )
            .ok()
            .and_then(|m| m.body().deserialize().ok())
            .unwrap_or_default();
        let conn = if !bus_addr.is_empty() {
            zbus::blocking::connection::Builder::address(bus_addr.as_str())
                .map_err(|e| format!("AT-SPI address error: {e}"))?
                .method_timeout(Duration::from_millis(1500))
                .build()
                .map_err(|e| format!("AT-SPI bus connect error: {e}"))?
        } else {
            session
        };
        Ok(Self {
            conn,
            pid_cache: HashMap::new(),
            item_cache: HashMap::new(),
            children_cache: HashMap::new(),
        })
    }

    fn clear_caches(&mut self) {
        self.pid_cache.clear();
        self.item_cache.clear();
        self.children_cache.clear();
    }

    fn call<B, R>(
        &self,
        dest: &str,
        path: &str,
        iface: &str,
        method: &str,
        body: &B,
    ) -> Result<R, String>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        self.conn
            .call_method(Some(dest), path, Some(iface), method, body)
            .map_err(|e| format!("DBus call {iface}.{method} failed: {e}"))?
            .body()
            .deserialize::<R>()
            .map_err(|e| format!("DBus decode {iface}.{method} failed: {e}"))
    }

    fn prop<T>(&self, dest: &str, path: &str, iface: &str, name: &str) -> Result<T, String>
    where
        T: TryFrom<OwnedValue>,
        T::Error: std::fmt::Display,
    {
        let v: OwnedValue = self.call(
            dest,
            path,
            "org.freedesktop.DBus.Properties",
            "Get",
            &(iface, name),
        )?;
        T::try_from(v).map_err(|e| format!("DBus prop {iface}.{name} failed: {e}"))
    }
}

impl AtspiSource for DbusAtspiSource {
    fn apps(&mut self) -> Result<Vec<ObjRef>, String> {
        let children: Vec<(String, OwnedObjectPath)> = self.call(
            "org.a11y.atspi.Registry",
            "/org/a11y/atspi/accessible/root",
            "org.a11y.atspi.Accessible",
            "GetChildren",
            &(),
        )?;
        Ok(children
            .into_iter()
            .map(|(bus, path)| ObjRef {
                bus,
                path: path.to_string(),
            })
            .collect())
    }

    fn pid(&mut self, bus: &str) -> Option<u32> {
        if let Some(&cached) = self.pid_cache.get(bus) {
            return cached;
        }
        let pid = self
            .call::<_, u32>(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetConnectionUnixProcessID",
                &(bus,),
            )
            .ok();
        self.pid_cache.insert(bus.to_string(), pid);
        pid
    }

    fn prefetch_app(&mut self, bus: &str) {
        let Ok(reply) = self.conn.call_method(
            Some(bus),
            "/org/a11y/atspi/cache",
            Some("org.a11y.atspi.Cache"),
            "GetItems",
            &(),
        ) else {
            return;
        };
        if let Ok(items) = reply.body().deserialize::<Vec<RawAtspiCacheItem>>() {
            if items.is_empty() {
                return;
            }
            let mut expected_counts: HashMap<ObjRef, i32> = HashMap::new();
            let mut grouped: HashMap<ObjRef, Vec<(i32, ObjRef)>> = HashMap::new();
            for (
                (obj_bus, obj_path),
                _app_ref,
                (par_bus, par_path),
                idx_in_parent,
                child_count,
                interfaces,
                name,
                role,
                description,
                states,
            ) in items
            {
                let obj = ObjRef {
                    bus: obj_bus,
                    path: obj_path.to_string(),
                };
                expected_counts.insert(obj.clone(), child_count);
                let par_p = par_path.to_string();
                if !par_bus.is_empty() && !par_p.is_empty() && par_p != "/org/a11y/atspi/null" {
                    let par = ObjRef {
                        bus: par_bus,
                        path: par_p,
                    };
                    grouped
                        .entry(par)
                        .or_default()
                        .push((idx_in_parent, obj.clone()));
                }
                self.item_cache.insert(
                    obj,
                    CachedAtspiItem {
                        name,
                        description,
                        role,
                        states,
                        interfaces,
                    },
                );
            }
            for (par, count) in expected_counts {
                if count == 0 {
                    self.children_cache.insert(par, Vec::new());
                } else if count > 0 {
                    if let Some(mut kids) = grouped.remove(&par) {
                        if kids.len() == count as usize {
                            kids.sort_by_key(|(idx, _)| *idx);
                            self.children_cache
                                .insert(par, kids.into_iter().map(|(_, o)| o).collect());
                        }
                    }
                }
            }
            return;
        }
        // Fallback for older AT-SPI2 LegacyCache signature `a((so)(so)(so)a(so)assusau)`.
        if let Ok(items) = reply.body().deserialize::<Vec<LegacyRawAtspiCacheItem>>() {
            for (
                (obj_bus, obj_path),
                _app_ref,
                _parent_ref,
                children,
                interfaces,
                name,
                role,
                description,
                states,
            ) in items
            {
                let obj = ObjRef {
                    bus: obj_bus,
                    path: obj_path.to_string(),
                };
                let kids: Vec<ObjRef> = children
                    .into_iter()
                    .map(|(b, p)| ObjRef {
                        bus: b,
                        path: p.to_string(),
                    })
                    .collect();
                self.children_cache.insert(obj.clone(), kids);
                self.item_cache.insert(
                    obj,
                    CachedAtspiItem {
                        name,
                        description,
                        role,
                        states,
                        interfaces,
                    },
                );
            }
        }
    }

    fn info(&mut self, obj: &ObjRef) -> Result<AtspiNodeInfo, String> {
        let (b, p) = (obj.bus.as_str(), obj.path.as_str());
        if let Some(cached) = self.item_cache.get(obj) {
            let role = cached.role;
            let role_name = role_name_from_id(role).to_string();
            let name = cached.name.clone();
            let description = cached.description.clone();
            let states = cached.states.clone();
            let interfaces = cached.interfaces.clone();
            let is_showing =
                crate::atspi_core::has_state(&states, crate::atspi_core::state::SHOWING);
            let extents = if is_showing && interfaces.iter().any(|i| i.ends_with("Component")) {
                self.call::<_, (i32, i32, i32, i32)>(
                    b,
                    p,
                    "org.a11y.atspi.Component",
                    "GetExtents",
                    &(0u32,),
                )
                .ok()
                .map(|(x, y, w, h)| [x, y, w, h])
            } else {
                None
            };
            return Ok(AtspiNodeInfo {
                role,
                role_name,
                name,
                description,
                states,
                interfaces,
                extents,
            });
        }
        let name: String = self.prop(b, p, "org.a11y.atspi.Accessible", "Name").unwrap_or_default();
        let description: String = self
            .prop(b, p, "org.a11y.atspi.Accessible", "Description")
            .unwrap_or_default();
        let role: u32 = self.call(b, p, "org.a11y.atspi.Accessible", "GetRole", &()).unwrap_or(0);
        let role_name: String = self
            .call(b, p, "org.a11y.atspi.Accessible", "GetRoleName", &())
            .unwrap_or_default();
        let states: Vec<u32> = self
            .call(b, p, "org.a11y.atspi.Accessible", "GetState", &())
            .unwrap_or_default();
        let interfaces: Vec<String> = self
            .call(b, p, "org.a11y.atspi.Accessible", "GetInterfaces", &())
            .unwrap_or_default();

        let is_showing = crate::atspi_core::has_state(&states, crate::atspi_core::state::SHOWING);
        let extents = if is_showing && interfaces.iter().any(|i| i.ends_with("Component")) {
            self.call::<_, (i32, i32, i32, i32)>(b, p, "org.a11y.atspi.Component", "GetExtents", &(0u32,))
                .ok()
                .map(|(x, y, w, h)| [x, y, w, h])
        } else {
            None
        };

        Ok(AtspiNodeInfo {
            role,
            role_name,
            name,
            description,
            states,
            interfaces,
            extents,
        })
    }

    fn children(&mut self, obj: &ObjRef) -> Result<Vec<ObjRef>, String> {
        if let Some(kids) = self.children_cache.get(obj) {
            return Ok(kids.clone());
        }
        let kids: Vec<(String, OwnedObjectPath)> = self.call(
            &obj.bus,
            &obj.path,
            "org.a11y.atspi.Accessible",
            "GetChildren",
            &(),
        )?;
        Ok(kids
            .into_iter()
            .map(|(bus, path)| ObjRef {
                bus,
                path: path.to_string(),
            })
            .collect())
    }

    fn text(&mut self, obj: &ObjRef, max: i32) -> Option<String> {
        let count: i32 = self
            .prop(&obj.bus, &obj.path, "org.a11y.atspi.Text", "CharacterCount")
            .ok()?;
        if count <= 0 {
            return None;
        }
        let end = count.min(max.max(1));
        self.call::<_, String>(&obj.bus, &obj.path, "org.a11y.atspi.Text", "GetText", &(0i32, end))
            .ok()
    }

    fn actions(&mut self, obj: &ObjRef) -> Vec<String> {
        let n: i32 = self
            .prop(&obj.bus, &obj.path, "org.a11y.atspi.Action", "NActions")
            .unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..n.clamp(0, 16) {
            if let Ok(name) = self.call::<_, String>(
                &obj.bus,
                &obj.path,
                "org.a11y.atspi.Action",
                "GetName",
                &(i,),
            ) {
                let norm = name.trim().to_ascii_lowercase();
                if !norm.is_empty() && !out.contains(&norm) {
                    out.push(norm);
                }
            }
        }
        out
    }

    fn do_action(&mut self, obj: &ObjRef, preferred: &[&str]) -> Result<(), String> {
        let n: i32 = self
            .prop(&obj.bus, &obj.path, "org.a11y.atspi.Action", "NActions")
            .unwrap_or(0);
        for want in preferred {
            for i in 0..n.clamp(0, 16) {
                if let Ok(name) = self.call::<_, String>(
                    &obj.bus,
                    &obj.path,
                    "org.a11y.atspi.Action",
                    "GetName",
                    &(i,),
                ) {
                    if name.trim().eq_ignore_ascii_case(want) {
                        let ok: bool = self.call(
                            &obj.bus,
                            &obj.path,
                            "org.a11y.atspi.Action",
                            "DoAction",
                            &(i,),
                        )?;
                        if ok {
                            return Ok(());
                        }
                    }
                }
            }
        }
        if n > 0 && preferred.is_empty() {
            let ok: bool = self.call(
                &obj.bus,
                &obj.path,
                "org.a11y.atspi.Action",
                "DoAction",
                &(0i32,),
            )?;
            if ok {
                return Ok(());
            }
        }
        Err("No matching AT-SPI action found".into())
    }

    fn grab_focus(&mut self, obj: &ObjRef) -> Result<(), String> {
        let ok: bool = self.call(
            &obj.bus,
            &obj.path,
            "org.a11y.atspi.Component",
            "GrabFocus",
            &(),
        )?;
        if ok {
            Ok(())
        } else {
            Err("GrabFocus returned false".into())
        }
    }

    fn set_text(&mut self, obj: &ObjRef, value: &str) -> Result<(), String> {
        if let Ok(true) = self.call::<_, bool>(
            &obj.bus,
            &obj.path,
            "org.a11y.atspi.EditableText",
            "SetTextContents",
            &(value,),
        ) {
            return Ok(());
        }
        // Fallback for Chromium/Electron/Firefox/Qt6 inputs where SetTextContents returns false
        // or is unimplemented, but DeleteText + InsertText works reliably.
        let existing_len: i32 = self
            .prop(&obj.bus, &obj.path, "org.a11y.atspi.Text", "CharacterCount")
            .unwrap_or(0);
        let deleted_ok = if existing_len > 0 {
            self.call::<_, bool>(
                &obj.bus,
                &obj.path,
                "org.a11y.atspi.EditableText",
                "DeleteText",
                &(0i32, existing_len),
            )
            .unwrap_or(false)
        } else {
            true
        };
        if value.is_empty() && existing_len > 0 && deleted_ok {
            return Ok(());
        }
        if !value.is_empty() {
            let char_len = value.chars().count().min(i32::MAX as usize) as i32;
            if let Ok(true) = self.call::<_, bool>(
                &obj.bus,
                &obj.path,
                "org.a11y.atspi.EditableText",
                "InsertText",
                &(0i32, value, char_len),
            ) {
                return Ok(());
            }
        }
        if let Ok(num) = value.trim().parse::<f64>() {
            if num.is_finite()
                && self
                    .call::<_, ()>(
                        &obj.bus,
                        &obj.path,
                        "org.freedesktop.DBus.Properties",
                        "Set",
                        &("org.a11y.atspi.Value", "CurrentValue", ZValue::from(num)),
                    )
                    .is_ok()
            {
                return Ok(());
            }
        }
        Err("Element does not support AT-SPI EditableText or Value".into())
    }

    fn insert_text_at_caret(&mut self, obj: &ObjRef, text: &str) -> Result<(), String> {
        let pos: i32 = self
            .prop(&obj.bus, &obj.path, "org.a11y.atspi.Text", "CaretOffset")
            .or_else(|_| self.prop(&obj.bus, &obj.path, "org.a11y.atspi.Text", "CharacterCount"))
            .unwrap_or(0)
            .max(0);
        let char_len = text.chars().count().min(i32::MAX as usize) as i32;
        let ok: bool = self.call(
            &obj.bus,
            &obj.path,
            "org.a11y.atspi.EditableText",
            "InsertText",
            &(pos, text, char_len),
        )?;
        if ok {
            Ok(())
        } else {
            Err("AT-SPI EditableText.InsertText returned false".into())
        }
    }

    fn caret_rect(&mut self, obj: &ObjRef) -> Option<Rect> {
        let offset: i32 = self
            .prop(&obj.bus, &obj.path, "org.a11y.atspi.Text", "CaretOffset")
            .ok()?;
        if offset < 0 {
            return None;
        }
        if let Ok((x, y, w, h)) = self.call::<_, (i32, i32, i32, i32)>(
            &obj.bus,
            &obj.path,
            "org.a11y.atspi.Text",
            "GetCharacterExtents",
            &(offset, 0u32), // ATSPI_COORD_TYPE_SCREEN = 0
        ) {
            if h > 0 && (x != 0 || y != 0 || w > 0) {
                return Some(Rect {
                    x: x as f64,
                    y: y as f64,
                    width: w.max(2) as f64,
                    height: h as f64,
                });
            }
        }
        // End-of-line caret: query previous character and place caret at its right edge.
        if offset > 0 {
            if let Ok((x, y, w, h)) = self.call::<_, (i32, i32, i32, i32)>(
                &obj.bus,
                &obj.path,
                "org.a11y.atspi.Text",
                "GetCharacterExtents",
                &(offset - 1, 0u32),
            ) {
                if h > 0 && w > 0 {
                    return Some(Rect {
                        x: (x + w) as f64,
                        y: y as f64,
                        width: 2.0,
                        height: h as f64,
                    });
                }
            }
        }
        None
    }

    fn select_item(&mut self, obj: &ObjRef) -> Result<(), String> {
        let v: OwnedValue = self.call(
            &obj.bus,
            &obj.path,
            "org.freedesktop.DBus.Properties",
            "Get",
            &("org.a11y.atspi.Accessible", "Parent"),
        )?;
        let st = zbus::zvariant::Structure::try_from(v)
            .map_err(|e| format!("AT-SPI Parent decode failed: {e}"))?;
        let fields = st.fields();
        if fields.len() < 2 {
            return Err("AT-SPI Parent reference incomplete".into());
        }
        let par_bus = match &fields[0] {
            ZValue::Str(s) => s.to_string(),
            _ => return Err("AT-SPI Parent bus is not a string".into()),
        };
        let par_path = match &fields[1] {
            ZValue::ObjectPath(p) => p.to_string(),
            _ => return Err("AT-SPI Parent path is not an object path".into()),
        };
        if par_bus.is_empty() || par_path.is_empty() || par_path == "/org/a11y/atspi/null" {
            return Err("AT-SPI Parent is null".into());
        }
        let idx: i32 = self.call(
            &obj.bus,
            &obj.path,
            "org.a11y.atspi.Accessible",
            "GetIndexInParent",
            &(),
        )?;
        if idx < 0 {
            return Err("AT-SPI GetIndexInParent returned negative index".into());
        }
        let ok: bool = self.call(
            &par_bus,
            &par_path,
            "org.a11y.atspi.Selection",
            "SelectChild",
            &(idx,),
        )?;
        if ok {
            Ok(())
        } else {
            Err("AT-SPI Selection.SelectChild returned false".into())
        }
    }

    fn scroll_into_view(&mut self, obj: &ObjRef) -> Result<(), String> {
        let ok: bool = self.call(
            &obj.bus,
            &obj.path,
            "org.a11y.atspi.Component",
            "ScrollTo",
            &(0u32,), // ATSPI_SCROLL_ANYWHERE
        )?;
        if ok {
            Ok(())
        } else {
            Err("AT-SPI Component.ScrollTo returned false".into())
        }
    }

    fn step_value(&mut self, obj: &ObjRef, increment: bool) -> Result<(), String> {
        let cur: f64 = self.prop(&obj.bus, &obj.path, "org.a11y.atspi.Value", "CurrentValue")?;
        let step = self
            .prop::<f64>(&obj.bus, &obj.path, "org.a11y.atspi.Value", "MinimumIncrement")
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0);
        let min_v = self
            .prop::<f64>(&obj.bus, &obj.path, "org.a11y.atspi.Value", "MinimumValue")
            .ok();
        let max_v = self
            .prop::<f64>(&obj.bus, &obj.path, "org.a11y.atspi.Value", "MaximumValue")
            .ok();
        let mut next = if increment { cur + step } else { cur - step };
        if let Some(lo) = min_v.filter(|v| v.is_finite()) {
            next = next.max(lo);
        }
        if let Some(hi) = max_v.filter(|v| v.is_finite()) {
            next = next.min(hi);
        }
        self.call::<_, ()>(
            &obj.bus,
            &obj.path,
            "org.freedesktop.DBus.Properties",
            "Set",
            &("org.a11y.atspi.Value", "CurrentValue", ZValue::from(next)),
        )
    }

    fn selected_text(&mut self, obj: &ObjRef, max: i32) -> Option<String> {
        let n: i32 = self
            .call(&obj.bus, &obj.path, "org.a11y.atspi.Text", "GetNSelections", &())
            .ok()?;
        if n <= 0 {
            return None;
        }
        let (start, end): (i32, i32) = self
            .call(&obj.bus, &obj.path, "org.a11y.atspi.Text", "GetSelection", &(0i32,))
            .ok()?;
        if end <= start {
            return None;
        }
        let clamped_end = end.min(start.saturating_add(max.max(1)));
        self.call::<_, String>(
            &obj.bus,
            &obj.path,
            "org.a11y.atspi.Text",
            "GetText",
            &(start, clamped_end),
        )
        .ok()
    }

    fn accessible_at_point(&mut self, obj: &ObjRef, x: i32, y: i32) -> Option<ObjRef> {
        let (bus, path): (String, OwnedObjectPath) = self
            .call(
                &obj.bus,
                &obj.path,
                "org.a11y.atspi.Component",
                "GetAccessibleAtPoint",
                &(x, y, 0u32), // ATSPI_COORD_TYPE_SCREEN = 0
            )
            .ok()?;
        let p = path.to_string();
        if bus.is_empty() || p.is_empty() || p == "/org/a11y/atspi/null" {
            None
        } else {
            Some(ObjRef { bus, path: p })
        }
    }
}

fn x11_capture_bgra(
    x: i16,
    y: i16,
    w: u16,
    h: u16,
    drawable_override: Option<u32>,
) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    let (conn, screen_num) = x11_connect()?;
    let target = drawable_override.unwrap_or_else(|| conn.setup().roots[screen_num].root);
    let reply = conn
        .get_image(X11ImageFormat::Z_PIXMAP, target, x, y, w, h, u32::MAX)
        .map_err(|e| DesktopError::state_unavailable(format!("X11 get_image failed: {e}")))?
        .reply()
        .map_err(|e| DesktopError::state_unavailable(format!("X11 get_image reply failed: {e}")))?;

    let expected = (w as usize) * (h as usize) * 4;
    if reply.data.len() >= expected {
        let mut bgra = reply.data[..expected].to_vec();
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        return Ok((bgra, w as u32, h as u32));
    }
    Err(DesktopError::state_unavailable(
        "X11 get_image returned unexpected pixel depth",
    ))
}

fn wayland_portal_screenshot_rgba() -> Result<(Vec<u8>, u32, u32), DesktopError> {
    let conn = DbusConnection::session()
        .map_err(|e| DesktopError::state_unavailable(format!("DBus session failed: {e}")))?;
    let mut opts: HashMap<&str, ZValue<'_>> = HashMap::new();
    opts.insert("interactive", ZValue::from(false));
    let req_path: OwnedObjectPath = conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Screenshot"),
            "Screenshot",
            &("", opts),
        )
        .map_err(|e| DesktopError::perm_denied(format!("Portal Screenshot failed: {e}")))?
        .body()
        .deserialize()
        .map_err(|e| DesktopError::state_unavailable(format!("Portal path decode failed: {e}")))?;

    let req_proxy = zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(&conn)
        .destination("org.freedesktop.portal.Desktop")
        .map_err(|e| DesktopError::state_unavailable(format!("Portal Request dest: {e}")))?
        .path(req_path)
        .map_err(|e| DesktopError::state_unavailable(format!("Portal Request path: {e}")))?
        .interface("org.freedesktop.portal.Request")
        .map_err(|e| DesktopError::state_unavailable(format!("Portal Request iface: {e}")))?
        .cache_properties(CacheProperties::No)
        .build()
        .map_err(|e| DesktopError::state_unavailable(format!("Portal Request proxy failed: {e}")))?;
    let mut sigs = req_proxy
        .receive_signal("Response")
        .map_err(|e| DesktopError::state_unavailable(format!("Portal Response signal failed: {e}")))?;
    let msg = sigs
        .next()
        .ok_or_else(|| DesktopError::state_unavailable("Portal Screenshot yielded no response"))?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg
        .body()
        .deserialize()
        .map_err(|e| DesktopError::state_unavailable(format!("Portal body decode failed: {e}")))?;
    if code != 0 {
        return Err(DesktopError::perm_denied(format!(
            "Wayland Screenshot portal denied or cancelled (code={code})"
        )));
    }
    let uri = results
        .get("uri")
        .and_then(|v| String::try_from(v.clone()).ok())
        .ok_or_else(|| DesktopError::state_unavailable("Portal response missing `uri`"))?;
    let raw_path = uri.strip_prefix("file://").unwrap_or(&uri);
    let path = {
        let b = raw_path.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                if let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3]) {
                    if let Ok(byte) = u8::from_str_radix(hex, 16) {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                }
            }
            out.push(b[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    let file = std::fs::File::open(&path)
        .map_err(|e| DesktopError::state_unavailable(format!("Cannot open portal PNG {path}: {e}")))?;
    let decoder = png::Decoder::new(BufReader::new(file));
    let mut reader = decoder
        .read_info()
        .map_err(|e| DesktopError::state_unavailable(format!("PNG header decode failed: {e}")))?;
    let buf_size = reader.output_buffer_size().ok_or_else(|| {
        DesktopError::state_unavailable("Portal PNG dimensions overflow buffer size")
    })?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| DesktopError::state_unavailable(format!("PNG frame decode failed: {e}")))?;
    let _ = std::fs::remove_file(path);

    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for c in buf[..info.buffer_size()].as_chunks::<3>().0 {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        other => {
            return Err(DesktopError::state_unavailable(format!(
                "Unsupported portal PNG color type: {other:?}"
            )));
        }
    };
    Ok((rgba, info.width, info.height))
}

fn decode_png_bytes_to_rgba(png_bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| DesktopError::state_unavailable(format!("PNG header decode failed: {e}")))?;
    let buf_size = reader.output_buffer_size().ok_or_else(|| {
        DesktopError::state_unavailable("PNG dimensions overflow buffer size")
    })?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| DesktopError::state_unavailable(format!("PNG frame decode failed: {e}")))?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(
                (info.width as usize)
                    .saturating_mul(info.height as usize)
                    .saturating_mul(4),
            );
            for c in buf[..info.buffer_size()].as_chunks::<3>().0 {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        other => {
            return Err(DesktopError::state_unavailable(format!(
                "Unsupported PNG color type: {other:?}"
            )));
        }
    };
    Ok((rgba, info.width, info.height))
}

/// Fast Wayland capture for wlroots compositors (Sway, Hyprland, River, Wayfire) via `grim`
/// writing directly to stdout with zero interactive dialogs or temp files.
fn wayland_grim_screenshot_rgba(bounds: Option<Rect>) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    let mut cmd = Command::new("grim");
    if let Some(b) = bounds {
        if b.width >= MIN_SCREENSHOT_DIM as f64 && b.height >= MIN_SCREENSHOT_DIM as f64 {
            let geom = format!(
                "{},{} {}x{}",
                b.x.round() as i32,
                b.y.round() as i32,
                b.width.round() as u32,
                b.height.round() as u32
            );
            cmd.args(["-g", &geom]);
        }
    }
    cmd.arg("-");
    let out = cmd
        .output()
        .map_err(|e| DesktopError::not_supported(format!("`grim` unavailable: {e}")))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(DesktopError::state_unavailable("`grim` capture failed"));
    }
    decode_png_bytes_to_rgba(&out.stdout)
}

fn x11_capture_window_composite(xid: u32, w: u16, h: u16) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    let (conn, _) = x11_connect()?;
    conn.composite_query_version(0, 4)
        .map_err(|e| DesktopError::state_unavailable(format!("XComposite query failed: {e}")))?
        .reply()
        .map_err(|e| DesktopError::state_unavailable(format!("XComposite reply failed: {e}")))?;
    let _ = conn.composite_redirect_window(xid, composite::Redirect::AUTOMATIC);
    let pixmap = conn
        .generate_id()
        .map_err(|e| DesktopError::state_unavailable(format!("X11 generate_id failed: {e}")))?;
    conn.composite_name_window_pixmap(xid, pixmap)
        .map_err(|e| DesktopError::state_unavailable(format!("XComposite name_pixmap failed: {e}")))?;
    let _ = conn.flush();
    struct PixmapGuard<'a>(&'a RustConnection, u32);
    impl Drop for PixmapGuard<'_> {
        fn drop(&mut self) {
            let _ = self.0.free_pixmap(self.1);
            let _ = self.0.flush();
        }
    }
    let _guard = PixmapGuard(&conn, pixmap);
    let reply = conn
        .get_image(X11ImageFormat::Z_PIXMAP, pixmap, 0, 0, w, h, u32::MAX)
        .map_err(|e| DesktopError::state_unavailable(format!("XComposite get_image failed: {e}")))?
        .reply()
        .map_err(|e| DesktopError::state_unavailable(format!("XComposite reply failed: {e}")))?;
    let expected = (w as usize) * (h as usize) * 4;
    if reply.data.len() >= expected {
        let mut bgra = reply.data[..expected].to_vec();
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        return Ok((bgra, w as u32, h as u32));
    }
    Err(DesktopError::state_unavailable(
        "XComposite get_image returned unexpected pixel depth",
    ))
}

fn x11_capture_bgra_clamped(
    bounds: Rect,
    drawable_override: Option<u32>,
) -> Result<(Vec<u8>, u32, u32, f64, f64), DesktopError> {
    if let Some(xid) = drawable_override {
        let w = bounds.width.round().clamp(1.0, u16::MAX as f64) as u16;
        let h = bounds.height.round().clamp(1.0, u16::MAX as f64) as u16;
        // Prefer XComposite off-screen window pixmap so occluded X11 windows capture cleanly.
        if let Ok((bgra, bw, bh)) = x11_capture_window_composite(xid, w, h) {
            return Ok((bgra, bw, bh, 0.0, 0.0));
        }
        let (bgra, bw, bh) = x11_capture_bgra(0, 0, w, h, Some(xid))?;
        return Ok((bgra, bw, bh, 0.0, 0.0));
    }
    let (conn, screen_num) = x11_connect()?;
    let scr = &conn.setup().roots[screen_num];
    let (cx, cy, cw, ch, ox, oy) = clamp_x11_capture_rect(
        bounds.x,
        bounds.y,
        bounds.width,
        bounds.height,
        scr.width_in_pixels,
        scr.height_in_pixels,
    )
    .ok_or_else(|| {
        DesktopError::state_unavailable("Target window is completely outside the X11 root screen")
    })?;
    let (bgra, bw, bh) = x11_capture_bgra(cx, cy, cw, ch, None)?;
    Ok((bgra, bw, bh, ox, oy))
}

fn run_temp_png_capture(cmd: &str, args: &[&str], tmp: &std::path::Path) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    struct RemoveOnDrop(std::path::PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _guard = RemoveOnDrop(tmp.to_path_buf());
    let status = Command::new(cmd)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| DesktopError::not_supported(format!("`{cmd}` unavailable: {e}")))?;
    if !status.success() {
        return Err(DesktopError::state_unavailable(format!(
            "`{cmd}` capture failed with {status}"
        )));
    }
    let bytes = std::fs::read(tmp)
        .map_err(|e| DesktopError::state_unavailable(format!("Failed reading `{cmd}` PNG: {e}")))?;
    decode_png_bytes_to_rgba(&bytes)
}

fn unique_temp_png_path(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "waystone_dp_{tag}_{}_{nanos}.png",
        std::process::id()
    ))
}

/// Captures a target `bounds` region on Wayland using the fastest silent backend available:
/// `grim` (wlroots/Sway/Hyprland) -> `spectacle -b -n` (KDE) -> `gnome-screenshot` (GNOME)
/// -> XDG Desktop Portal `Screenshot`, accurately cropping full-desktop images to `bounds`.
fn wayland_capture_rgba_cropped(bounds: Rect) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    if let Ok(res) = wayland_grim_screenshot_rgba(Some(bounds)) {
        return Ok(res);
    }
    let desktop_bounds = list_displays()
        .map(|l| l.virtual_bounds)
        .unwrap_or(bounds);
    let comp = current_compositor();

    let crop_full = |(rgba, rw, rh): (Vec<u8>, u32, u32)| -> (Vec<u8>, u32, u32) {
        crop_desktop_rgba_to_bounds(&rgba, rw, rh, desktop_bounds, bounds).unwrap_or((rgba, rw, rh))
    };

    if comp == LinuxCompositor::Kde {
        let tmp = unique_temp_png_path("spectacle");
        let tmp_s = tmp.to_string_lossy().into_owned();
        if let Ok(full) = run_temp_png_capture("spectacle", &["-b", "-n", "-f", "-o", &tmp_s], &tmp)
        {
            return Ok(crop_full(full));
        }
    }
    if comp == LinuxCompositor::Gnome {
        let tmp = unique_temp_png_path("gnome");
        let tmp_s = tmp.to_string_lossy().into_owned();
        if let Ok(full) = run_temp_png_capture("gnome-screenshot", &["-f", &tmp_s], &tmp) {
            return Ok(crop_full(full));
        }
    }
    let full = wayland_portal_screenshot_rgba()?;
    Ok(crop_full(full))
}

fn shift_mask_rects(mask_rects: &[Rect], ox: f64, oy: f64) -> Vec<Rect> {
    if ox.abs() < 0.5 && oy.abs() < 0.5 {
        return mask_rects.to_vec();
    }
    mask_rects
        .iter()
        .map(|r| Rect {
            x: r.x - ox,
            y: r.y - oy,
            width: r.width,
            height: r.height,
        })
        .collect()
}

fn capture_region_raw_rgba(
    bounds: Rect,
    window_xid: Option<u32>,
    private_window_only: bool,
    mask_rects: &[Rect],
) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    if is_wayland_session() {
        if let Ok((mut rgba, rw, rh)) = wayland_capture_rgba_cropped(bounds) {
            if !mask_rects.is_empty() {
                crate::image_enc::mask_password_rects(&mut rgba, rw, rh, mask_rects);
            }
            return Ok((rgba, rw, rh));
        }
    }
    if has_x11() {
        if private_window_only {
            if let Some(xid) = window_xid {
                if let Ok((mut bgra, bw, bh, _, _)) = x11_capture_bgra_clamped(bounds, Some(xid)) {
                    if !mask_rects.is_empty() {
                        crate::image_enc::mask_password_rects(&mut bgra, bw, bh, mask_rects);
                    }
                    crate::image_enc::bgra_to_rgba_in_place(&mut bgra);
                    return Ok((bgra, bw, bh));
                }
            }
        }
        if let Ok((mut bgra, bw, bh, ox, oy)) = x11_capture_bgra_clamped(bounds, None) {
            if !mask_rects.is_empty() {
                let shifted = shift_mask_rects(mask_rects, ox, oy);
                crate::image_enc::mask_password_rects(&mut bgra, bw, bh, &shifted);
            }
            crate::image_enc::bgra_to_rgba_in_place(&mut bgra);
            return Ok((bgra, bw, bh));
        }
    }
    Err(DesktopError::not_supported(
        "Raw pixel capture requires `grim`/`spectacle`/`gnome-screenshot`/XDG Portal on Wayland, or X11.",
    ))
}

#[allow(clippy::too_many_arguments)]
fn capture_region_encoded(
    bounds: Rect,
    window_xid: Option<u32>,
    private_window_only: bool,
    private_app: Option<&str>,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
    mask_rects: &[Rect],
    som: Option<&SomOverlayContext<'_>>,
) -> Result<(String, ImageMeta), DesktopError> {
    if is_wayland_session() && private_app.is_none() {
        if let Ok((mut rgba, rw, rh)) = wayland_capture_rgba_cropped(bounds) {
            if !mask_rects.is_empty() {
                crate::image_enc::mask_password_rects(&mut rgba, rw, rh, mask_rects);
            }
            return capture_slice_to_encoded_image_with_som(
                &rgba, rw, rh, max_edge, format, max_bytes, region, false, som,
            )
            .map_err(|e| DesktopError::invalid_args(e.to_string()));
        }
    }

    if has_x11() {
        if let Some(app_q) = private_app {
            let wins = list_windows(app_q, None)?;
            let cw = bounds.width.round().max(1.0) as u32;
            let ch = bounds.height.round().max(1.0) as u32;
            let mut canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
            for w in wins {
                if let Ok((wb, ww, wh)) = x11_capture_bgra(
                    0,
                    0,
                    w.bounds.width.round().max(1.0) as u16,
                    w.bounds.height.round().max(1.0) as u16,
                    Some(w.window_id as u32),
                ) {
                    let ox = (w.bounds.x - bounds.x).round() as i32;
                    let oy = (w.bounds.y - bounds.y).round() as i32;
                    for ry in 0..wh as i32 {
                        let dy = oy + ry;
                        if dy < 0 || dy >= ch as i32 {
                            continue;
                        }
                        for rx in 0..ww as i32 {
                            let dx = ox + rx;
                            if dx < 0 || dx >= cw as i32 {
                                continue;
                            }
                            let si = ((ry as usize) * (ww as usize) + (rx as usize)) * 4;
                            let di = ((dy as usize) * (cw as usize) + (dx as usize)) * 4;
                            canvas[di..di + 4].copy_from_slice(&wb[si..si + 4]);
                        }
                    }
                }
            }
            if !mask_rects.is_empty() {
                crate::image_enc::mask_password_rects(&mut canvas, cw, ch, mask_rects);
            }
            return capture_slice_to_encoded_image_with_som(
                &canvas, cw, ch, max_edge, format, max_bytes, region, true, som,
            )
            .map_err(|e| DesktopError::invalid_args(e.to_string()));
        }

        if private_window_only {
            if let Some(xid) = window_xid {
                if let Ok((mut bgra, bw, bh, _, _)) = x11_capture_bgra_clamped(bounds, Some(xid)) {
                    if !mask_rects.is_empty() {
                        crate::image_enc::mask_password_rects(&mut bgra, bw, bh, mask_rects);
                    }
                    return capture_slice_to_encoded_image_with_som(
                        &bgra, bw, bh, max_edge, format, max_bytes, region, true, som,
                    )
                    .map_err(|e| DesktopError::invalid_args(e.to_string()));
                }
            }
        }

        if let Ok((mut bgra, bw, bh, ox, oy)) = x11_capture_bgra_clamped(bounds, None) {
            if !mask_rects.is_empty() {
                let shifted = shift_mask_rects(mask_rects, ox, oy);
                crate::image_enc::mask_password_rects(&mut bgra, bw, bh, &shifted);
            }
            let shifted_som = som.map(|s| SomOverlayContext {
                elements: s.elements,
                window_bounds: s.window_bounds,
                extra_offset_x: s.extra_offset_x + ox,
                extra_offset_y: s.extra_offset_y + oy,
            });
            return capture_slice_to_encoded_image_with_som(
                &bgra,
                bw,
                bh,
                max_edge,
                format,
                max_bytes,
                region,
                true,
                shifted_som.as_ref(),
            )
            .map_err(|e| DesktopError::invalid_args(e.to_string()));
        }
    }

    let tmp = unique_temp_png_path("cli");
    let tmp_s = tmp.to_string_lossy().into_owned();
    let geom = format!(
        "{}x{}+{}+{}",
        bounds.width.round().max(MIN_SCREENSHOT_DIM as f64) as u32,
        bounds.height.round().max(MIN_SCREENSHOT_DIM as f64) as u32,
        bounds.x.round() as i32,
        bounds.y.round() as i32
    );
    let captured = run_temp_png_capture("maim", &["-g", &geom, &tmp_s], &tmp).or_else(|_| {
        let tmp2 = unique_temp_png_path("scrot");
        let tmp2_s = tmp2.to_string_lossy().into_owned();
        let desktop_bounds = list_displays()
            .map(|l| l.virtual_bounds)
            .unwrap_or(bounds);
        run_temp_png_capture("scrot", &["-o", &tmp2_s], &tmp2).map(|(rgba, rw, rh)| {
            crop_desktop_rgba_to_bounds(&rgba, rw, rh, desktop_bounds, bounds)
                .unwrap_or((rgba, rw, rh))
        })
    });
    let (mut rgba, rw, rh) = captured.map_err(|_| {
        DesktopError::not_supported(
            "Screen capture requires `grim`/`spectacle`/`gnome-screenshot`/XDG Portal on Wayland, or X11/`maim`/`scrot`.",
        )
    })?;
    if !mask_rects.is_empty() {
        crate::image_enc::mask_password_rects(&mut rgba, rw, rh, mask_rects);
    }
    capture_slice_to_encoded_image_with_som(
        &rgba, rw, rh, max_edge, format, max_bytes, region, false, som,
    )
    .map_err(|e| DesktopError::invalid_args(e.to_string()))
}

pub fn list_apps() -> Result<Vec<AppInfo>, DesktopError> {
    let wins = parse_wmctrl_windows()?;
    let mut apps = BTreeMap::<u32, AppInfo>::new();
    for w in wins {
        let entry = apps.entry(w.pid).or_insert_with(|| AppInfo {
            name: w.title.clone(),
            pid: w.pid,
            executable: read_proc_exe(w.pid),
            window_count: 0,
            is_foreground: false,
            is_taskbar: false,
            is_elevated: w.is_elevated,
            bounds: Some(w.bounds),
        });
        entry.window_count += 1;
        if w.is_focused {
            entry.is_foreground = true;
        }
        if w.is_elevated {
            entry.is_elevated = true;
        }
    }
    Ok(apps.into_values().collect())
}

pub fn list_windows(app: &str, display: Option<&str>) -> Result<Vec<WindowInfo>, DesktopError> {
    let q = app.trim().to_ascii_lowercase();
    let d_q = display.map(str::trim).filter(|s| !s.is_empty());
    let target_display_id = if let Some(d) = d_q {
        let layout = list_displays()?;
        Some(resolve_display_id(&layout, d)?.id.clone())
    } else {
        None
    };

    let mut pid_meta: HashMap<u32, (String, String)> = HashMap::new();
    let mut wins: Vec<WindowInfo> = parse_wmctrl_windows()?
        .into_iter()
        .filter(|w| {
            let (exe, comm) = pid_meta
                .entry(w.pid)
                .or_insert_with(|| (read_proc_exe(w.pid), read_proc_comm(w.pid)));
            crate::backend::common::match_linux_app_query(
                &q,
                &w.title,
                &w.class_name,
                exe,
                comm,
                w.pid,
            )
            .is_some()
        })
        .collect();
    if wins.is_empty() {
        return Err(DesktopError::app_not_found(format!(
            "No visible windows matched `{}`",
            crate::model::sanitize_error_token(app)
        )));
    }
    if let Some(ref did) = target_display_id {
        wins.retain(|w| w.display_id.as_deref() == Some(did.as_str()));
    }
    Ok(wins)
}

pub fn get_app_state(
    params: &GetStateParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<AppSnapshot, DesktopError> {
    let win = resolve_live_window(params.window_id, &params.app)?;
    check_sensitive_linux(win.pid, &win.class_name, &win.title, cfg, true)?;
    let start_time = read_proc_start_time(win.pid);

    let mut elements = Vec::new();
    let mut lines = Vec::new();
    let mut ax_included = false;
    let mut truncated_by_nodes = false;
    let mut truncated_by_depth = false;
    let mut visited_nodes = 0usize;
    let mut focused_summary = None;
    let mut selected_text = None;
    let mut caret_rect = None;
    let mut notes = Vec::new();

    if params.include_ax {
        match with_atspi_source(|src| {
            walk_atspi_app_ext(
                src,
                win.pid,
                start_time,
                &read_proc_start_time,
                win.window_id,
                win.bounds,
                params.max_tree_depth,
                params.max_tree_nodes,
                params.text_limit,
                params.interactive_only,
            )
        }) {
            Ok(walked) => {
                store_atspi_objs(win.window_id, walked.obj_by_element_id);
                elements = walked.elements;
                lines = walked.lines;
                visited_nodes = walked.visited;
                truncated_by_nodes = walked.truncated_by_nodes;
                truncated_by_depth = walked.truncated_by_depth;
                focused_summary = walked.focused_summary;
                selected_text = walked.selected_text;
                caret_rect = walked.caret_rect;
                ax_included = true;
                if elements.is_empty() {
                    let exe = read_proc_exe(win.pid);
                    notes.push(atspi_empty_tree_hint(&exe, &win.class_name, &win.title));
                }
            }
            Err(e) => notes.push(format!("AT-SPI2 tree unavailable: {e}")),
        }
    }

    let prev_cached = session.get_by_window_id(win.window_id);
    let effective_region: Option<Rect> = if let Some(ref spec) = params.region_spec {
        let cached_meta = spec
            .screenshot_id
            .as_deref()
            .and_then(|sid| session.get_screenshot(sid))
            .and_then(|c| c.image_meta)
            .or_else(|| prev_cached.as_ref().and_then(|p| p.image_meta.clone()));
        Some(resolve_region_to_local_pixels(
            spec,
            win.bounds,
            cached_meta.as_deref(),
        )?)
    } else {
        params.region
    };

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

    let want_diff_crop = params.diff_crop
        && params.include_screenshot
        && effective_region.is_none()
        && params.since_image_hash.is_some();
    let mut ocr_added = false;
    let mut image_meta: Option<ImageMeta> = None;
    let mut screenshot_base64: Option<String> = None;

    if params.include_ocr || want_diff_crop {
        if let Ok((rgba, rw, rh)) = capture_region_raw_rgba(
            win.bounds,
            Some(win.window_id as u32),
            params.private_window_only,
            &password_masks,
        ) {
            if params.include_ocr {
                let ocr_recs = crate::ocr::recognize_text_from_rgba(
                    &rgba,
                    rw,
                    rh,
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
                let som_els: &[ElementRecord] = if !elements.is_empty() {
                    &elements
                } else if let Some(ref prev) = prev_cached {
                    &prev.elements
                } else {
                    &[]
                };
                let som_ctx = params.som_overlay.then_some(SomOverlayContext {
                    elements: som_els,
                    window_bounds: win.bounds,
                    extra_offset_x: 0.0,
                    extra_offset_y: 0.0,
                });
                match capture_slice_to_encoded_image_with_som(
                    &rgba,
                    rw,
                    rh,
                    params.max_image_edge,
                    params.image_format,
                    params.max_image_bytes,
                    effective_region,
                    false,
                    som_ctx.as_ref(),
                ) {
                    Ok((mut b64, mut meta)) => {
                        if want_diff_crop {
                            if let Some(prev_im) =
                                prev_cached.as_ref().and_then(|p| p.image_meta.as_ref())
                            {
                                let (regions, ratio) = crate::image_enc::compute_changed_regions(
                                    &prev_im.patch_grid,
                                    &meta.patch_grid,
                                    meta.width,
                                    meta.height,
                                    24,
                                );
                                if !regions.is_empty() && ratio < 0.75 {
                                    if let Some(crop_r) = crate::image_enc::compute_diff_crop_rect(
                                        &regions, &meta, rw, rh,
                                    ) {
                                        if let Ok((crop_b64, mut crop_meta)) =
                                            capture_slice_to_encoded_image_with_som(
                                                &rgba,
                                                rw,
                                                rh,
                                                params.max_image_edge,
                                                params.image_format,
                                                params.max_image_bytes,
                                                Some(crop_r),
                                                false,
                                                som_ctx.as_ref(),
                                            )
                                        {
                                            crop_meta.changed_regions = regions;
                                            crop_meta.changed_ratio = Some(ratio);
                                            b64 = crop_b64;
                                            meta = crop_meta;
                                        }
                                    }
                                }
                            }
                        }
                        image_meta = Some(meta);
                        screenshot_base64 = Some(b64);
                    }
                    Err(e) => notes.push(e.to_string()),
                }
            }
        }
    }

    if params.include_screenshot && image_meta.is_none() {
        let som_els: &[ElementRecord] = if !elements.is_empty() {
            &elements
        } else if let Some(ref prev) = prev_cached {
            &prev.elements
        } else {
            &[]
        };
        let som_ctx = params.som_overlay.then_some(SomOverlayContext {
            elements: som_els,
            window_bounds: win.bounds,
            extra_offset_x: 0.0,
            extra_offset_y: 0.0,
        });
        match capture_region_encoded(
            win.bounds,
            Some(win.window_id as u32),
            params.private_window_only,
            None,
            params.max_image_edge,
            params.image_format,
            params.max_image_bytes,
            effective_region,
            &password_masks,
            som_ctx.as_ref(),
        ) {
            Ok((b64, meta)) => {
                image_meta = Some(meta);
                screenshot_base64 = Some(b64);
            }
            Err(e) => notes.push(e.message),
        }
    } else if !params.include_screenshot {
        image_meta = prev_cached
            .as_ref()
            .and_then(|c| c.image_meta.as_deref().cloned());
    }

    if let (Some(ref mut im), Some(ref prev)) = (&mut image_meta, &prev_cached) {
        if params.since_image_hash.is_some() && im.changed_regions.is_empty() {
            if let Some(ref prev_im) = prev.image_meta {
                let (regions, ratio) = crate::image_enc::compute_changed_regions(
                    &prev_im.patch_grid,
                    &im.patch_grid,
                    im.width,
                    im.height,
                    24,
                );
                if !regions.is_empty() {
                    im.changed_regions = regions;
                    im.changed_ratio = Some(ratio);
                }
            }
        }
    }

    let full_tree_text = lines.join("\n");
    let tree_hash = hash_tree_text(&full_tree_text);
    let mut diff_only_rendered = false;
    let tree_text = if params.diff_only && params.include_ax {
        let baseline = prev_cached.as_ref().filter(|c| {
            c.ax_valid
                && !c.elements.is_empty()
                && params
                    .since_tree_hash
                    .map(|req_h| c.tree_hash == req_h)
                    .unwrap_or(true)
        });
        if let Some(prev) = baseline {
            diff_only_rendered = true;
            compute_ax_diff_tree(&prev.elements, &elements, win.bounds)
        } else {
            notes.push(
                "diff_only requested without a matching cached baseline; returned full accessibility tree."
                    .into(),
            );
            full_tree_text
        }
    } else {
        full_tree_text
    };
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
            app_name: win.title.clone(),
            pid: win.pid,
            window_id: win.window_id,
            window_bounds: win.bounds,
            image_meta: image_meta_arc,
            elements: Arc::new(elements.clone()),
            tree_hash,
            ax_valid: ax_included || ocr_added,
            process_start_time: start_time,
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
            app_name: win.title.clone(),
            pid: win.pid,
            window_id: win.window_id,
            window_bounds: win.bounds,
            image_meta: image_meta_arc,
            elements: Arc::new(Vec::new()),
            tree_hash: 0,
            ax_valid: false,
            process_start_time: start_time,
            last_unverified_action_sig: None,
            updated_at: Instant::now(),
        });
    }
    let exe_alias = read_proc_exe(win.pid);
    let comm_alias = read_proc_comm(win.pid);
    session.register_aliases(
        win.window_id,
        &[exe_alias, comm_alias, win.class_name.clone()],
    );

    let (cursor_pos, cursor_shape) = query_linux_cursor_info();

    if unchanged {
        return Ok(AppSnapshot {
            app_name: win.title.clone(),
            pid: win.pid,
            window: win,
            focused_summary,
            selected_text,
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
            cursor_pos,
            cursor_shape,
            caret_rect,
            diff_only_rendered: false,
            delimit_untrusted: cfg.delimit_untrusted_content,
        });
    }

    Ok(AppSnapshot {
        app_name: win.title.clone(),
        pid: win.pid,
        window: win,
        focused_summary,
        selected_text,
        tree_text,
        elements,
        image_meta,
        screenshot_base64,
        ax_included: ax_included || ocr_added,
        tree_hash,
        unchanged: false,
        ax_delta_summary,
        truncated: truncated_by_nodes || truncated_by_depth,
        truncated_by_nodes,
        truncated_by_depth,
        visited_nodes,
        note: if notes.is_empty() {
            None
        } else {
            Some(notes.join(" "))
        },
        captured_at: Instant::now(),
        cursor_pos,
        cursor_shape,
        caret_rect,
        diff_only_rendered,
        delimit_untrusted: cfg.delimit_untrusted_content,
    })
}

fn query_linux_cursor_info() -> (Option<(i32, i32)>, Option<String>) {
    if is_wayland_session() && current_compositor() == LinuxCompositor::Hyprland {
        let pos =
            run_cli_output("hyprctl", &["cursorpos", "-j"]).and_then(|s| parse_hyprctl_cursorpos(&s));
        return (pos, None);
    }
    if has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            if conn
                .xfixes_query_version(5, 0)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some()
            {
                if let Some(reply) = conn
                    .xfixes_get_cursor_image_and_name()
                    .ok()
                    .and_then(|c| c.reply().ok())
                {
                    let name = String::from_utf8_lossy(&reply.name);
                    return (
                        Some((reply.x as i32, reply.y as i32)),
                        normalize_x11_cursor_name(&name),
                    );
                }
            }
            let root = conn.setup().roots[screen_num].root;
            let pos = conn
                .query_pointer(root)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| (r.root_x as i32, r.root_y as i32));
            return (pos, None);
        }
    }
    (None, None)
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
            max_tree_depth: 48,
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

fn lookup_cached_linux_element<'a>(
    cached: &'a CachedAppState,
    element_index: Option<usize>,
    element_id: Option<&str>,
) -> Result<&'a ElementRecord, DesktopError> {
    if let Some(expected_st) = cached.process_start_time {
        if read_proc_start_time(cached.pid) != Some(expected_st) {
            return Err(DesktopError::stale(
                "Target process exited or PID was reused; call `get_app_state` again.",
            ));
        }
    }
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
    let idx = element_index
        .ok_or_else(|| DesktopError::invalid_args("Provide `element_index` or `element_id`"))?;
    if idx == 0 || idx > cached.elements.len() {
        return Err(DesktopError::invalid_index(format!(
            "Element index {idx} is out of range (1..={})",
            cached.elements.len()
        )));
    }
    Ok(&cached.elements[idx - 1])
}

fn modifier_keysyms(mods: &[Modifier]) -> Vec<u32> {
    mods.iter()
        .map(|m| match m {
            Modifier::Shift => 0xFFE1,
            Modifier::Ctrl => 0xFFE3,
            Modifier::Alt => 0xFFE9,
            Modifier::Super => 0xFFEB,
        })
        .collect()
}

fn x11_keysym_to_keycode_with_shift(conn: &RustConnection, keysym: u32) -> Option<(u8, bool)> {
    let min_kc = conn.setup().min_keycode;
    let max_kc = conn.setup().max_keycode;
    let count = ((max_kc as u16).saturating_sub(min_kc as u16) + 1).min(u8::MAX as u16) as u8;
    let map = conn.get_keyboard_mapping(min_kc, count).ok()?.reply().ok()?;
    let per = map.keysyms_per_keycode as usize;
    if per == 0 {
        return None;
    }
    let mut shifted_fallback: Option<u8> = None;
    for (idx, chunk) in map.keysyms.chunks_exact(per).enumerate() {
        let Some(kc) = u8::try_from(min_kc as usize + idx).ok() else {
            continue;
        };
        if chunk.first() == Some(&keysym) {
            return Some((kc, false));
        }
        if per >= 2 && chunk[1] == keysym && shifted_fallback.is_none() {
            shifted_fallback = Some(kc);
        } else if per >= 3 && chunk[2] == keysym {
            return Some((kc, false));
        } else if per >= 4 && chunk[3] == keysym && shifted_fallback.is_none() {
            shifted_fallback = Some(kc);
        }
    }
    shifted_fallback.map(|kc| (kc, true))
}

fn x11_keysym_to_keycode(conn: &RustConnection, keysym: u32) -> Option<u8> {
    x11_keysym_to_keycode_with_shift(conn, keysym).map(|(kc, _)| kc)
}

fn x11_xtest_type_ascii(text: &str) -> Result<(), DesktopError> {
    if !text
        .chars()
        .all(|c| c.is_ascii_graphic() || matches!(c, ' ' | '\t' | '\n' | '\r'))
    {
        return Err(DesktopError::not_supported(
            "Pure-Rust X11 XTest typing supports ASCII characters; install `xdotool`, `wtype`, or `dotool` for Unicode text.",
        ));
    }
    let (conn, _) = x11_connect()?;
    for ch in text.chars() {
        let key = match ch {
            '\n' | '\r' => KeyCode::Enter,
            '\t' => KeyCode::Tab,
            ' ' => KeyCode::Space,
            c => KeyCode::Char(c),
        };
        let keysym = to_x11_keysym_code(key).ok_or_else(|| {
            DesktopError::not_supported(format!("No X11 keysym for character `{ch}`"))
        })?;
        let (kc, needs_shift) = x11_keysym_to_keycode_with_shift(&conn, keysym).ok_or_else(|| {
            DesktopError::not_supported(format!("No X11 keycode for character `{ch}`"))
        })?;
        let mods = if needs_shift {
            vec![Modifier::Shift]
        } else {
            Vec::new()
        };
        let guard = X11ModifiersGuard::press(&conn, &mods)?;
        x11_fake_key(&conn, kc, true)?;
        x11_fake_key(&conn, kc, false)?;
        drop(guard);
    }
    let _ = conn.flush();
    Ok(())
}

struct X11ModifiersGuard<'a> {
    conn: &'a RustConnection,
    keycodes: Vec<u8>,
}

impl<'a> X11ModifiersGuard<'a> {
    fn press(conn: &'a RustConnection, modifiers: &[Modifier]) -> Result<Self, DesktopError> {
        let mod_kcs: Vec<u8> = modifier_keysyms(modifiers)
            .into_iter()
            .filter_map(|ks| x11_keysym_to_keycode(conn, ks))
            .collect();
        let mut guard = Self {
            conn,
            keycodes: Vec::with_capacity(mod_kcs.len()),
        };
        for kc in mod_kcs {
            x11_fake_key(conn, kc, true)?;
            guard.keycodes.push(kc);
        }
        Ok(guard)
    }
}

impl Drop for X11ModifiersGuard<'_> {
    fn drop(&mut self) {
        for &kc in self.keycodes.iter().rev() {
            let _ = x11_fake_key(self.conn, kc, false);
        }
        let _ = self.conn.flush();
    }
}

fn x11_fake_key(conn: &RustConnection, keycode: u8, press: bool) -> Result<(), DesktopError> {
    let ty = if press { 2 } else { 3 };
    conn.xtest_fake_input(ty, keycode, 0, x11rb::NONE, 0, 0, 0)
        .map_err(|e| DesktopError::action_failed(format!("XTest key failed: {e}")))?;
    Ok(())
}

fn x11_fake_pointer(
    conn: &RustConnection,
    root: u32,
    ty: u8,
    detail: u8,
    x: i16,
    y: i16,
) -> Result<(), DesktopError> {
    conn.xtest_fake_input(ty, detail, 0, root, x, y, 0)
        .map_err(|e| DesktopError::action_failed(format!("XTest pointer failed: {e}")))?;
    Ok(())
}

fn resolve_linux_ocr_target(
    app: &str,
    window_id: Option<i64>,
    ocr_text: &str,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<(WindowInfo, String, Rect), DesktopError> {
    let win = resolve_live_window(window_id, app)?;
    check_sensitive_linux(win.pid, &win.class_name, &win.title, cfg, false)?;
    if let Some(cached) = session.get_by_window_id(win.window_id) {
        if let Some((lbl, rect)) = crate::ocr::find_text_target_bounds(&cached.elements, ocr_text) {
            return Ok((win, lbl, rect));
        }
    }
    let (rgba, rw, rh) = capture_region_raw_rgba(win.bounds, Some(win.window_id as u32), false, &[])?;
    let recs = crate::ocr::recognize_text_from_rgba(&rgba, rw, rh, win.bounds, win.window_id, 1);
    let (lbl, rect) = crate::ocr::find_text_target_bounds(&recs, ocr_text).ok_or_else(|| {
        DesktopError::stale(format!(
            "No visible OCR text matching `{ocr_text}` found in `{}` (install `tesseract` for Linux OCR).",
            win.title
        ))
    })?;
    Ok((win, lbl, rect))
}

fn wayland_ydotool_mousemove(sx: f64, sy: f64) -> Result<(), DesktopError> {
    let x_s = format!("{}", sx.round() as i32);
    let y_s = format!("{}", sy.round() as i32);
    run_cli_tool("ydotool", &["mousemove", "--absolute", "-x", &x_s, "-y", &y_s])
}

fn wayland_ydotool_click_code(button: &str) -> &'static str {
    match button {
        "right" => "0xC1",
        "middle" => "0xC2",
        _ => "0xC0",
    }
}

fn wayland_ydotool_key(parsed: &crate::keys::ParsedKey) -> Result<(), DesktopError> {
    let args = format_ydotool_key_args(parsed)
        .ok_or_else(|| DesktopError::not_supported("No Linux evdev keycode mapping for key"))?;
    let mut full = Vec::with_capacity(args.len() + 1);
    full.push("key");
    full.extend(args.iter().map(String::as_str));
    run_cli_tool("ydotool", &full)
}

fn screen_point_to_dotool_ratio(sx: f64, sy: f64) -> (f64, f64) {
    let vb = list_displays()
        .map(|l| l.virtual_bounds)
        .unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        });
    let nx = ((sx - vb.x) / vb.width.max(1.0)).clamp(0.0, 1.0);
    let ny = ((sy - vb.y) / vb.height.max(1.0)).clamp(0.0, 1.0);
    (nx, ny)
}

fn dotool_mod_name(m: Modifier) -> &'static str {
    match m {
        Modifier::Ctrl => "ctrl",
        Modifier::Shift => "shift",
        Modifier::Alt => "alt",
        Modifier::Super => "super",
    }
}

fn wayland_dotool_click(
    sx: f64,
    sy: f64,
    button: &str,
    count: u32,
    modifiers: &[Modifier],
) -> Result<(), DesktopError> {
    let (nx, ny) = screen_point_to_dotool_ratio(sx, sy);
    let mut script = format!("mouseto {nx:.6} {ny:.6}\n");
    for &m in modifiers {
        script.push_str(&format!("keydown {}\n", dotool_mod_name(m)));
    }
    let btn = match button {
        "right" => "right",
        "middle" => "middle",
        _ => "left",
    };
    for _ in 0..count.max(1) {
        script.push_str(&format!("click {btn}\n"));
    }
    for &m in modifiers.iter().rev() {
        script.push_str(&format!("keyup {}\n", dotool_mod_name(m)));
    }
    run_cli_tool_stdin("dotool", &[], &script)
}

fn wayland_dotool_hover(sx: f64, sy: f64) -> Result<(), DesktopError> {
    let (nx, ny) = screen_point_to_dotool_ratio(sx, sy);
    run_cli_tool_stdin("dotool", &[], &format!("mouseto {nx:.6} {ny:.6}\n"))
}

fn wayland_dotool_scroll(
    sx: f64,
    sy: f64,
    direction: &str,
    count: u32,
) -> Result<(), DesktopError> {
    let (nx, ny) = screen_point_to_dotool_ratio(sx, sy);
    let steps = (count as i32).max(1);
    let cmd = match direction.trim().to_ascii_lowercase().as_str() {
        "up" => format!("wheel {steps}"),
        "down" => format!("wheel -{steps}"),
        "left" => format!("hwheel -{steps}"),
        "right" => format!("hwheel {steps}"),
        _ => format!("wheel -{steps}"),
    };
    run_cli_tool_stdin("dotool", &[], &format!("mouseto {nx:.6} {ny:.6}\n{cmd}\n"))
}

fn wayland_dotool_drag(
    fx: f64,
    fy: f64,
    tx: f64,
    ty: f64,
    button: &str,
    steps: u32,
) -> Result<(), DesktopError> {
    let btn = match button {
        "right" => "right",
        "middle" => "middle",
        _ => "left",
    };
    let (fnx, fny) = screen_point_to_dotool_ratio(fx, fy);
    let mut script = format!("mouseto {fnx:.6} {fny:.6}\nbuttondown {btn}\n");
    let st = steps.clamp(1, 30);
    for s in 1..=st {
        let t = s as f64 / st as f64;
        let (nx, ny) = screen_point_to_dotool_ratio(fx + (tx - fx) * t, fy + (ty - fy) * t);
        script.push_str(&format!("mouseto {nx:.6} {ny:.6}\n"));
    }
    script.push_str(&format!("buttonup {btn}\n"));
    run_cli_tool_stdin("dotool", &[], &script)
}

fn wayland_dotool_type(text: &str) -> Result<(), DesktopError> {
    let mut script = String::new();
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            script.push_str("key enter\n");
        }
        if !line.is_empty() {
            script.push_str("type ");
            script.push_str(line.trim_end_matches('\r'));
            script.push('\n');
        }
    }
    run_cli_tool_stdin("dotool", &[], &script)
}

fn wayland_dotool_key(parsed: &crate::keys::ParsedKey) -> Result<(), DesktopError> {
    let spec = format_dotool_key_spec(parsed)
        .ok_or_else(|| DesktopError::not_supported("No dotool mapping for key"))?;
    run_cli_tool_stdin("dotool", &[], &format!("key {spec}\n"))
}

struct PortalRemoteDesktopSession {
    conn: DbusConnection,
    session_handle: OwnedObjectPath,
}

static PORTAL_RD_SESSION: OnceLock<Mutex<Option<PortalRemoteDesktopSession>>> = OnceLock::new();
static PORTAL_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

fn portal_request_and_wait(
    conn: &DbusConnection,
    method: &str,
    build_call: impl FnOnce(&str) -> Result<OwnedObjectPath, String>,
) -> Result<HashMap<String, OwnedValue>, String> {
    let seq = PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let handle_token = format!("waystone_{}_{seq}", std::process::id());
    let sender = conn
        .unique_name()
        .map(|n| n.as_str().trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let expected_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{handle_token}");
    // Subscribe BEFORE sending the request to prevent the XDG Portal Response race condition.
    let pre_proxy = zbus::blocking::proxy::Builder::<zbus::blocking::Proxy>::new(conn)
        .destination("org.freedesktop.portal.Desktop")
        .map_err(|e| format!("Portal {method} dest: {e}"))?
        .path(expected_path.as_str())
        .map_err(|e| format!("Portal {method} path: {e}"))?
        .interface("org.freedesktop.portal.Request")
        .map_err(|e| format!("Portal {method} iface: {e}"))?
        .cache_properties(CacheProperties::No)
        .build()
        .map_err(|e| format!("Portal {method} proxy: {e}"))?;
    let mut sigs = pre_proxy
        .receive_signal("Response")
        .map_err(|e| format!("Portal {method} Response signal: {e}"))?;

    let _actual_path = build_call(&handle_token)?;
    let msg = sigs
        .next()
        .ok_or_else(|| format!("Portal {method} yielded no Response signal"))?;
    let (code, results): (u32, HashMap<String, OwnedValue>) = msg
        .body()
        .deserialize()
        .map_err(|e| format!("Portal {method} Response decode: {e}"))?;
    if code != 0 {
        return Err(format!("Portal {method} denied or cancelled (code={code})"));
    }
    Ok(results)
}

fn load_portal_restore_token() -> Option<String> {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    let path = portal_restore_token_path(xdg.as_deref(), home.as_deref())?;
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn save_portal_restore_token(token: &str) {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return;
    }
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    let Some(path) = portal_restore_token_path(xdg.as_deref(), home.as_deref()) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&path, trimmed).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
}

fn open_portal_remote_desktop_session() -> Result<PortalRemoteDesktopSession, String> {
    let conn = DbusConnection::session().map_err(|e| format!("DBus session failed: {e}"))?;
    let seq = PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let session_tok = format!("waystone_rd_{}_{seq}", std::process::id());
    let create_res = portal_request_and_wait(&conn, "CreateSession", |handle_tok| {
        let mut opts: HashMap<&str, ZValue<'_>> = HashMap::new();
        opts.insert("handle_token", ZValue::from(handle_tok));
        opts.insert("session_handle_token", ZValue::from(session_tok.as_str()));
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.RemoteDesktop"),
            "CreateSession",
            &(opts,),
        )
        .map_err(|e| format!("RemoteDesktop.CreateSession failed: {e}"))?
        .body()
        .deserialize()
        .map_err(|e| format!("CreateSession path decode: {e}"))
    })?;
    let session_str = create_res
        .get("session_handle")
        .and_then(|v| String::try_from(v.clone()).ok())
        .ok_or_else(|| "RemoteDesktop.CreateSession missing session_handle".to_string())?;
    let session_handle = OwnedObjectPath::try_from(session_str)
        .map_err(|e| format!("Invalid session_handle path: {e}"))?;

    let saved_token = load_portal_restore_token();
    portal_request_and_wait(&conn, "SelectDevices", |handle_tok| {
        let mut opts: HashMap<&str, ZValue<'_>> = HashMap::new();
        opts.insert("handle_token", ZValue::from(handle_tok));
        opts.insert("types", ZValue::from(3u32)); // 1=Keyboard | 2=Pointer
        opts.insert("persist_mode", ZValue::from(2u32)); // Persistent across restarts
        if let Some(ref tok) = saved_token {
            opts.insert("restore_token", ZValue::from(tok.as_str()));
        }
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.RemoteDesktop"),
            "SelectDevices",
            &(&session_handle, opts),
        )
        .map_err(|e| format!("RemoteDesktop.SelectDevices failed: {e}"))?
        .body()
        .deserialize()
        .map_err(|e| format!("SelectDevices path decode: {e}"))
    })?;

    let start_res = portal_request_and_wait(&conn, "Start", |handle_tok| {
        let mut opts: HashMap<&str, ZValue<'_>> = HashMap::new();
        opts.insert("handle_token", ZValue::from(handle_tok));
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.RemoteDesktop"),
            "Start",
            &(&session_handle, "", opts),
        )
        .map_err(|e| format!("RemoteDesktop.Start failed: {e}"))?
        .body()
        .deserialize()
        .map_err(|e| format!("Start path decode: {e}"))
    })?;
    if let Some(new_tok) = start_res
        .get("restore_token")
        .and_then(|v| String::try_from(v.clone()).ok())
    {
        save_portal_restore_token(&new_tok);
    }
    Ok(PortalRemoteDesktopSession {
        conn,
        session_handle,
    })
}

fn with_portal_remote_desktop<T>(
    mut f: impl FnMut(&PortalRemoteDesktopSession) -> Result<T, String>,
) -> Result<T, DesktopError> {
    let mut guard = PORTAL_RD_SESSION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| DesktopError::action_failed("Portal RemoteDesktop mutex poisoned"))?;
    if guard.is_none() {
        *guard = Some(
            open_portal_remote_desktop_session().map_err(DesktopError::not_supported)?,
        );
    }
    if let Some(ref sess) = *guard {
        if let Ok(v) = f(sess) {
            return Ok(v);
        }
        *guard = None;
    }
    let fresh = open_portal_remote_desktop_session().map_err(DesktopError::not_supported)?;
    let res = f(&fresh).map_err(DesktopError::action_failed)?;
    *guard = Some(fresh);
    Ok(res)
}

fn portal_notify_keysym(
    sess: &PortalRemoteDesktopSession,
    keysym: u32,
    pressed: bool,
) -> Result<(), String> {
    let empty_opts: HashMap<&str, ZValue<'_>> = HashMap::new();
    let state: u32 = u32::from(pressed);
    sess.conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.RemoteDesktop"),
            "NotifyKeyboardKeysym",
            &(&sess.session_handle, empty_opts, keysym as i32, state),
        )
        .map_err(|e| format!("NotifyKeyboardKeysym failed: {e}"))?;
    Ok(())
}

fn wayland_portal_press_key(parsed: &crate::keys::ParsedKey) -> Result<(), DesktopError> {
    let main_ks = to_x11_keysym_code(parsed.key)
        .ok_or_else(|| DesktopError::not_supported("No keysym for Portal RemoteDesktop"))?;
    let mod_kss = modifier_keysyms(&parsed.modifiers);
    with_portal_remote_desktop(|sess| {
        for &mks in &mod_kss {
            portal_notify_keysym(sess, mks, true)?;
        }
        let res = portal_notify_keysym(sess, main_ks, true)
            .and_then(|_| portal_notify_keysym(sess, main_ks, false));
        for &mks in mod_kss.iter().rev() {
            let _ = portal_notify_keysym(sess, mks, false);
        }
        res
    })
}

fn wayland_portal_type_text(text: &str) -> Result<(), DesktopError> {
    let mut keysyms = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let key = match ch {
            '\n' | '\r' => KeyCode::Enter,
            '\t' => KeyCode::Tab,
            ' ' => KeyCode::Space,
            c => KeyCode::Char(c),
        };
        let ks = to_x11_keysym_code(key)
            .ok_or_else(|| DesktopError::not_supported(format!("No keysym for `{ch}`")))?;
        keysyms.push(ks);
    }
    with_portal_remote_desktop(|sess| {
        for &ks in &keysyms {
            portal_notify_keysym(sess, ks, true)?;
            portal_notify_keysym(sess, ks, false)?;
        }
        Ok(())
    })
}

fn wayland_wtype_key(parsed: &crate::keys::ParsedKey) -> Result<(), DesktopError> {
    let mut args: Vec<String> = Vec::new();
    let mod_name = |m: Modifier| match m {
        Modifier::Ctrl => "ctrl",
        Modifier::Alt => "alt",
        Modifier::Shift => "shift",
        Modifier::Super => "logo",
    };
    for &m in &parsed.modifiers {
        args.push("-M".into());
        args.push(mod_name(m).into());
    }
    let key_str = match parsed.key {
        KeyCode::Enter => "Return".to_string(),
        KeyCode::Escape => "Escape".to_string(),
        KeyCode::Tab => "Tab".to_string(),
        KeyCode::Backspace => "BackSpace".to_string(),
        KeyCode::Delete => "Delete".to_string(),
        KeyCode::Insert => "Insert".to_string(),
        KeyCode::Space => "space".to_string(),
        KeyCode::Up => "Up".to_string(),
        KeyCode::Down => "Down".to_string(),
        KeyCode::Left => "Left".to_string(),
        KeyCode::Right => "Right".to_string(),
        KeyCode::Home => "Home".to_string(),
        KeyCode::End => "End".to_string(),
        KeyCode::PageUp => "Prior".to_string(),
        KeyCode::PageDown => "Next".to_string(),
        KeyCode::CapsLock => "Caps_Lock".to_string(),
        KeyCode::PrintScreen => "Print".to_string(),
        KeyCode::Pause => "Pause".to_string(),
        KeyCode::F(n) => format!("F{n}"),
        KeyCode::Numpad(n) => format!("KP_{n}"),
        KeyCode::Char(c) => c.to_string(),
    };
    if matches!(parsed.key, KeyCode::Char(_)) && parsed.modifiers.is_empty() {
        args.push("--".into());
        args.push(key_str);
    } else {
        args.push("-k".into());
        args.push(key_str);
    }
    for &m in parsed.modifiers.iter().rev() {
        args.push("-m".into());
        args.push(mod_name(m).into());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_cli_tool("wtype", &arg_refs)
}

pub fn click(
    params: &ClickParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let cached = params
        .window_id
        .and_then(|wid| session.get_by_window_id(wid))
        .or_else(|| session.get(&params.app));
    if params.verify_patch == Some(true)
        && params
            .screenshot_id
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return Err(DesktopError::invalid_args(
            "`verify_patch: true` requires `screenshot_id` from a prior `get_app_state(include_screenshot: true)` call.",
        ));
    }

    let (sx, sy, wid, pid) = if let Some(ocr_q) = params
        .ocr_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (win, matched_lbl, rect) =
            resolve_linux_ocr_target(&params.app, params.window_id, ocr_q, cfg, session)?;
        if cfg.safety_gate {
            safety::check_target_element("OcrText", &matched_lbl, &win.title, params.confirm)?;
        }
        let (cx, cy) = rect.center();
        (cx, cy, win.window_id, win.pid)
    } else if params.element_index.is_some() || params.element_id.is_some() {
        let c = cached.as_ref().ok_or_else(|| {
            DesktopError::stale("Call `get_app_state` first before clicking an element on Linux.")
        })?;
        check_sensitive_linux(c.pid, &c.app_name, &c.app_name, cfg, false)?;
        let rec = lookup_cached_linux_element(c, params.element_index, params.element_id.as_deref())?;
        if cfg.safety_gate {
            safety::check_target_element(&rec.role, &rec.name, &c.app_name, params.confirm)?;
        }
        if params.click_method != "global" && params.mouse_button == "left" && params.click_count <= 1 && params.modifiers.is_empty() {
            if let Some(obj) = lookup_atspi_obj(c.window_id, &rec.element_id) {
                if with_atspi_source(|src| {
                    src.do_action(&obj, &["click", "press", "activate", "toggle", "jump", "open"])
                })
                .is_ok()
                {
                    return Ok(ActionReceipt {
                        delivery: DeliveryStatus::DeliveredUnverified,
                        via: "atspi_action".into(),
                        message: format!("Clicked [{}] {} via AT-SPI2.", rec.index, rec.role),
                        window_id: c.window_id,
                        pre_action_tree_hash: Some(c.tree_hash),
                        allow_hash_verification: true,
                        settle_after_action: false,
                    });
                }
            }
        }
        let b = rec
            .bounds
            .ok_or_else(|| DesktopError::state_unavailable("Element has no bounds"))?;
        let (cx, cy) = b.center();
        (cx, cy, c.window_id, c.pid)
    } else if let (Some(x), Some(y)) = (params.x, params.y) {
        let win = resolve_live_window(params.window_id, &params.app)?;
        check_sensitive_linux(win.pid, &win.class_name, &win.title, cfg, false)?;
        let img_meta = cached
            .as_ref()
            .filter(|c| c.window_id == win.window_id)
            .and_then(|c| c.image_meta.as_deref());
        let (rx, ry) = resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            win.bounds,
            img_meta,
        )?;
        let explicit_verify = params.verify_patch == Some(true);
        let verify_meta = if explicit_verify {
            let sid = params
                .screenshot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DesktopError::invalid_args(
                        "`verify_patch: true` requires `screenshot_id` from a prior `get_app_state(include_screenshot: true)` call.",
                    )
                })?;
            let matched = img_meta
                .filter(|m| m.screenshot_id == sid)
                .cloned()
                .or_else(|| {
                    session
                        .get_screenshot(sid)
                        .filter(|c| c.window_id == win.window_id)
                        .and_then(|c| c.image_meta.map(|arc| (*arc).clone()))
                })
                .or_else(|| {
                    session
                        .get_screen_screenshot(sid)
                        .map(|c| (*c.image_meta).clone())
                });
            let Some(meta) = matched else {
                return Err(DesktopError::stale(format!(
                    "Unknown or expired `screenshot_id` `{sid}` for `verify_patch: true`; call `get_app_state(include_screenshot: true)` again."
                )));
            };
            Some(meta)
        } else if cfg.verify_visual_patch {
            img_meta.cloned()
        } else {
            None
        };
        if let Some(ref im) = verify_meta {
            if im.patch_grid.len() == 256 {
                if let Ok((_, live_im)) = capture_region_encoded(
                    win.bounds,
                    Some(win.window_id as u32),
                    false,
                    None,
                    im.width.max(im.height),
                    ImageFormat::Jpeg,
                    DEFAULT_MAX_IMAGE_BYTES,
                    None,
                    &[],
                    None,
                ) {
                    if live_im.patch_grid.len() == 256 {
                        let nx = ((rx - win.bounds.x) / win.bounds.width.max(1.0)).clamp(0.0, 0.9999);
                        let ny = ((ry - win.bounds.y) / win.bounds.height.max(1.0)).clamp(0.0, 0.9999);
                        let idx = (((ny * 16.0) as usize).min(15)) * 16 + (((nx * 16.0) as usize).min(15));
                        if !patch_cell_matches(&im.patch_grid, nx, ny, live_im.patch_grid[idx], 36) {
                            return Err(DesktopError::stale(
                                "Visual patch at click coordinates changed since screenshot; re-observe with `get_app_state`.",
                            ));
                        }
                    }
                } else if explicit_verify {
                    return Err(DesktopError::state_unavailable(
                        "Unable to capture live visual patch for `verify_patch: true`; re-observe with `get_app_state`.",
                    ));
                }
            } else if explicit_verify {
                return Err(DesktopError::stale(
                    "Cached screenshot lacks visual patch metadata for `verify_patch: true`; call `get_app_state(include_screenshot: true)` again.",
                ));
            }
        }
        (rx, ry, win.window_id, win.pid)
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

    let btn: u8 = match params.mouse_button.as_str() {
        "left" => 1,
        "middle" => 2,
        "right" => 3,
        other => {
            return Err(DesktopError::invalid_args(format!(
                "`mouse_button` must be `left`, `right`, or `middle` (got `{other}`)"
            )));
        }
    };
    let _ = pid;

    if is_wayland_session() {
        if params.modifiers.is_empty() && wayland_ydotool_mousemove(sx, sy).is_ok() {
            let code = wayland_ydotool_click_code(params.mouse_button.as_str());
            let mut ok = true;
            for _ in 0..params.click_count.max(1) {
                if run_cli_tool("ydotool", &["click", code]).is_err() {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Ok(ActionReceipt {
                    delivery: DeliveryStatus::DeliveredUnverified,
                    via: "ydotool".into(),
                    message: format!("Clicked at screen ({sx:.0}, {sy:.0}) via Wayland ydotool."),
                    window_id: wid,
                    pre_action_tree_hash: None,
                    allow_hash_verification: false,
                    settle_after_action: false,
                });
            }
        }
        if wayland_dotool_click(
            sx,
            sy,
            params.mouse_button.as_str(),
            params.click_count,
            &params.modifiers,
        )
        .is_ok()
        {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "dotool".into(),
                message: format!("Clicked at screen ({sx:.0}, {sy:.0}) via Wayland dotool."),
                window_id: wid,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }

    if has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            let root = conn.setup().roots[screen_num].root;
            let mods_guard = X11ModifiersGuard::press(&conn, &params.modifiers)?;
            let xi = sx.round() as i16;
            let yi = sy.round() as i16;
            x11_fake_pointer(&conn, root, 6, 0, xi, yi)?;
            for _ in 0..params.click_count.max(1) {
                x11_fake_pointer(&conn, root, 4, btn, xi, yi)?;
                x11_fake_pointer(&conn, root, 5, btn, xi, yi)?;
            }
            drop(mods_guard);
            let _ = conn.flush();
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "x11_xtest".into(),
                message: format!("Clicked at screen ({sx:.0}, {sy:.0}) via X11 XTest."),
                window_id: wid,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }

    let x_s = format!("{}", sx.round() as i32);
    let y_s = format!("{}", sy.round() as i32);
    let rep_s = params.click_count.max(1).to_string();
    let btn_s = btn.to_string();
    run_cli_tool(
        "xdotool",
        &["mousemove", "--sync", &x_s, &y_s, "click", "--repeat", &rep_s, &btn_s],
    )
    .map_err(|_| {
        DesktopError::not_supported(
            "Coordinate click requires `ydotool` or `dotool` on Wayland, or X11/`xdotool`.",
        )
    })?;
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Clicked at screen ({sx:.0}, {sy:.0}) via xdotool."),
        window_id: wid,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn hover(
    params: &HoverParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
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
    let cached = params
        .window_id
        .and_then(|wid| session.get_by_window_id(wid))
        .or_else(|| session.get(&params.app));
    let (sx, sy, wid) = if let Some(ocr_q) = params
        .ocr_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (win, _lbl, rect) =
            resolve_linux_ocr_target(&params.app, params.window_id, ocr_q, cfg, session)?;
        let (cx, cy) = rect.center();
        (cx, cy, win.window_id)
    } else if params.element_index.is_some() || params.element_id.is_some() {
        let c = cached.as_ref().ok_or_else(|| {
            DesktopError::stale("Call `get_app_state` first before hovering an element on Linux.")
        })?;
        let rec = lookup_cached_linux_element(c, params.element_index, params.element_id.as_deref())?;
        let b = rec
            .bounds
            .ok_or_else(|| DesktopError::state_unavailable("Element has no bounds"))?;
        let (cx, cy) = b.center();
        (cx, cy, c.window_id)
    } else if let (Some(x), Some(y)) = (params.x, params.y) {
        let win = resolve_live_window(params.window_id, &params.app)?;
        let img_meta = cached
            .as_ref()
            .filter(|c| c.window_id == win.window_id)
            .and_then(|c| c.image_meta.as_deref());
        let (rx, ry) = resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            win.bounds,
            img_meta,
        )?;
        (rx, ry, win.window_id)
    } else {
        return Err(DesktopError::invalid_args(
            "Provide `element_index`/`element_id` or `x` and `y`",
        ));
    };

    if is_wayland_session() {
        if wayland_ydotool_mousemove(sx, sy).is_ok() {
            if params.dwell_ms > 0 {
                std::thread::sleep(Duration::from_millis(params.dwell_ms.min(5000)));
            }
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "ydotool".into(),
                message: format!("Hovered pointer at screen ({sx:.0}, {sy:.0}) via Wayland ydotool."),
                window_id: wid,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
        if wayland_dotool_hover(sx, sy).is_ok() {
            if params.dwell_ms > 0 {
                std::thread::sleep(Duration::from_millis(params.dwell_ms.min(5000)));
            }
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "dotool".into(),
                message: format!("Hovered pointer at screen ({sx:.0}, {sy:.0}) via Wayland dotool."),
                window_id: wid,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }

    if has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            let root = conn.setup().roots[screen_num].root;
            x11_fake_pointer(&conn, root, 6, 0, sx.round() as i16, sy.round() as i16)?;
            let _ = conn.flush();
            if params.dwell_ms > 0 {
                std::thread::sleep(Duration::from_millis(params.dwell_ms.min(5000)));
            }
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "x11_xtest".into(),
                message: format!("Hovered pointer at screen ({sx:.0}, {sy:.0}) via X11 XTest."),
                window_id: wid,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }

    let x_s = format!("{}", sx.round() as i32);
    let y_s = format!("{}", sy.round() as i32);
    run_cli_tool("xdotool", &["mousemove", "--sync", &x_s, &y_s]).map_err(|_| {
        DesktopError::not_supported(
            "Hover requires `ydotool` or `dotool` on Wayland, or X11/`xdotool`.",
        )
    })?;
    if params.dwell_ms > 0 {
        std::thread::sleep(Duration::from_millis(params.dwell_ms.min(5000)));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Hovered pointer at screen ({sx:.0}, {sy:.0})."),
        window_id: wid,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn perform_secondary_action(
    params: &SecondaryActionParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let cached = params
        .window_id
        .and_then(|wid| session.get_by_window_id(wid))
        .or_else(|| session.get(&params.app))
        .ok_or_else(|| {
            DesktopError::stale("Call `get_app_state` first before performing action on Linux.")
        })?;
    check_sensitive_linux(cached.pid, &cached.app_name, &cached.app_name, cfg, false)?;
    let rec = lookup_cached_linux_element(
        &cached,
        params.element_index,
        params.element_id.as_deref(),
    )?;
    if cfg.safety_gate {
        safety::check_target_element(&rec.role, &rec.name, &cached.app_name, params.confirm)?;
    }
    let obj = lookup_atspi_obj(cached.window_id, &rec.element_id).ok_or_else(|| {
        DesktopError::stale("AT-SPI2 object reference not cached; call `get_app_state`.")
    })?;
    let act = params.action.trim().to_ascii_lowercase();
    let act_res = with_atspi_source(|src| match act.as_str() {
        "focus" => src.grab_focus(&obj),
        "scroll_into_view" => src.scroll_into_view(&obj),
        "increment" => src.step_value(&obj, true),
        "decrement" => src.step_value(&obj, false),
        "invoke" | "press" | "default_action" | "toggle" => {
            src.do_action(&obj, &["click", "press", "activate", "toggle", "jump", "open"])
        }
        "expand" | "collapse" => {
            src.do_action(&obj, &["expand or contract", "toggle", "activate", "click"])
        }
        "select" => src
            .do_action(&obj, &["select", "click", "activate"])
            .or_else(|_| src.select_item(&obj)),
        other => src.do_action(&obj, &[other]),
    });
    match (act.as_str(), act_res) {
        (_, Ok(())) => {}
        ("focus", Err(e)) => return Err(DesktopError::action_failed(e)),
        ("scroll_into_view" | "increment" | "decrement", Err(e)) => {
            return Err(DesktopError::not_supported(e));
        }
        (_, Err(e)) => return Err(DesktopError::uncertain(e)),
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: format!("atspi:{act}"),
        message: format!("Performed `{act}` on [{}] {} via AT-SPI2.", rec.index, rec.role),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn scroll(
    params: &ScrollParams,
    _cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let win = resolve_live_window(params.window_id, &params.app)?;
    let cached = session.get_by_window_id(win.window_id);
    let (sx, sy) = if params.element_index.is_some() || params.element_id.is_some() {
        let c = cached.as_ref().ok_or_else(|| {
            DesktopError::stale("Call `get_app_state` first before scrolling an element on Linux.")
        })?;
        let rec = lookup_cached_linux_element(c, params.element_index, params.element_id.as_deref())?;
        rec.bounds
            .map(|b| b.center())
            .unwrap_or_else(|| win.bounds.center())
    } else if let (Some(x), Some(y)) = (params.x, params.y) {
        resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            win.bounds,
            cached.as_ref().and_then(|c| c.image_meta.as_deref()),
        )?
    } else {
        win.bounds.center()
    };
    let btn: u8 = match params.direction.trim().to_ascii_lowercase().as_str() {
        "up" => 4,
        "down" => 5,
        "left" => 6,
        "right" => 7,
        other => {
            return Err(DesktopError::invalid_args(format!(
                "`direction` must be up/down/left/right (got `{other}`)"
            )));
        }
    };
    let count = (params.pages * 5.0).round().clamp(1.0, 50.0) as u32;
    if is_wayland_session() {
        if wayland_ydotool_mousemove(sx, sy).is_ok() {
            let steps = (count as i32).max(1);
            let (dx, dy) = match params.direction.trim().to_ascii_lowercase().as_str() {
                "up" => (0, steps),
                "down" => (0, -steps),
                "left" => (-steps, 0),
                "right" => (steps, 0),
                _ => (0, -steps),
            };
            let dx_s = dx.to_string();
            let dy_s = dy.to_string();
            if run_cli_tool("ydotool", &["mousemove", "--wheel", "-x", &dx_s, "-y", &dy_s]).is_ok()
            {
                return Ok(ActionReceipt {
                    delivery: DeliveryStatus::DeliveredUnverified,
                    via: "ydotool".into(),
                    message: format!(
                        "Scrolled `{}` ({count}) at ({sx:.0}, {sy:.0}) via Wayland ydotool.",
                        params.direction
                    ),
                    window_id: win.window_id,
                    pre_action_tree_hash: None,
                    allow_hash_verification: false,
                    settle_after_action: false,
                });
            }
        }
        if wayland_dotool_scroll(sx, sy, &params.direction, count).is_ok() {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "dotool".into(),
                message: format!(
                    "Scrolled `{}` ({count}) at ({sx:.0}, {sy:.0}) via Wayland dotool.",
                    params.direction
                ),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }
    if has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            let root = conn.setup().roots[screen_num].root;
            let xi = sx.round() as i16;
            let yi = sy.round() as i16;
            x11_fake_pointer(&conn, root, 6, 0, xi, yi)?;
            for _ in 0..count {
                x11_fake_pointer(&conn, root, 4, btn, xi, yi)?;
                x11_fake_pointer(&conn, root, 5, btn, xi, yi)?;
            }
            let _ = conn.flush();
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "x11_xtest".into(),
                message: format!("Scrolled `{}` ({count}) at ({sx:.0}, {sy:.0}).", params.direction),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }
    let x_s = format!("{}", sx.round() as i32);
    let y_s = format!("{}", sy.round() as i32);
    let cnt_s = count.to_string();
    let btn_s = btn.to_string();
    run_cli_tool(
        "xdotool",
        &["mousemove", "--sync", &x_s, &y_s, "click", "--repeat", &cnt_s, &btn_s],
    )
    .map_err(|_| {
        DesktopError::not_supported(
            "Scroll requires `ydotool` or `dotool` on Wayland, or X11/`xdotool`.",
        )
    })?;
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Scrolled `{}` ({count}) at ({sx:.0}, {sy:.0}).", params.direction),
        window_id: win.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn drag(
    params: &DragParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    if !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "Drag on Linux requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }
    let win = resolve_live_window(params.window_id, &params.app)?;
    check_sensitive_linux(win.pid, &win.class_name, &win.title, cfg, false)?;
    let cached = session.get_by_window_id(win.window_id);
    let img_meta = cached.as_ref().and_then(|c| c.image_meta.clone());
    let (fx, fy) = if params.from_element_index.is_some() || params.from_element_id.is_some() {
        let c = cached.as_ref().ok_or_else(|| {
            DesktopError::stale("Call `get_app_state` first before element drag on Linux.")
        })?;
        let rec = lookup_cached_linux_element(
            c,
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
            win.bounds,
            img_meta.as_deref(),
        )?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide source drag target (`from_element_id`/`from_element_index` or `from_x`/`from_y`)",
        ));
    };
    let (tx, ty) = if params.to_element_index.is_some() || params.to_element_id.is_some() {
        let c = cached.as_ref().ok_or_else(|| {
            DesktopError::stale("Call `get_app_state` first before element drag on Linux.")
        })?;
        let rec = lookup_cached_linux_element(
            c,
            params.to_element_index,
            params.to_element_id.as_deref(),
        )?;
        rec.bounds
            .ok_or_else(|| {
                DesktopError::state_unavailable("Destination drag element has no bounds")
            })?
            .center()
    } else if let (Some(x), Some(y)) = (params.to_x, params.to_y) {
        resolve_point_to_screen(
            x,
            y,
            params.coord_space,
            params.screenshot_id.as_deref(),
            win.bounds,
            img_meta.as_deref(),
        )?
    } else {
        return Err(DesktopError::invalid_args(
            "Provide destination drag target (`to_element_id`/`to_element_index` or `to_x`/`to_y`)",
        ));
    };
    let btn: u8 = match params.mouse_button.to_ascii_lowercase().as_str() {
        "right" => 3,
        "middle" => 2,
        _ => 1,
    };

    if is_wayland_session() {
        let (down_hex, up_hex) = match params.mouse_button.to_ascii_lowercase().as_str() {
            "right" => ("0x41", "0x81"),
            "middle" => ("0x42", "0x82"),
            _ => ("0x40", "0x80"),
        };
        if wayland_ydotool_mousemove(fx, fy).is_ok()
            && run_cli_tool("ydotool", &["click", down_hex]).is_ok()
        {
            let steps = params.steps.clamp(1, 30);
            let step_delay = (params.duration_ms.min(5000) / steps as u64).max(5);
            for s in 1..=steps {
                let t = s as f64 / steps as f64;
                let cx = fx + (tx - fx) * t;
                let cy = fy + (ty - fy) * t;
                if let Err(e) = wayland_ydotool_mousemove(cx, cy) {
                    let _ = run_cli_tool("ydotool", &["click", up_hex]);
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(step_delay));
            }
            run_cli_tool("ydotool", &["click", up_hex])?;
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "ydotool".into(),
                message: "Drag delivered via Wayland ydotool.".into(),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
        if wayland_dotool_drag(
            fx,
            fy,
            tx,
            ty,
            params.mouse_button.as_str(),
            params.steps,
        )
        .is_ok()
        {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "dotool".into(),
                message: "Drag delivered via Wayland dotool.".into(),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }

    if has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            let root = conn.setup().roots[screen_num].root;
            let mods_guard = X11ModifiersGuard::press(&conn, &params.modifiers)?;
            x11_fake_pointer(&conn, root, 6, 0, fx.round() as i16, fy.round() as i16)?;
            x11_fake_pointer(&conn, root, 4, btn, fx.round() as i16, fy.round() as i16)?;
            let _ = conn.flush();
            let steps = params.steps.clamp(1, 60);
            let total_ms = params.duration_ms.min(5000);
            let step_delay = (total_ms / steps as u64).max(1);
            for s in 1..=steps {
                let t = s as f64 / steps as f64;
                let cx = (fx + (tx - fx) * t).round() as i16;
                let cy = (fy + (ty - fy) * t).round() as i16;
                if let Err(e) = x11_fake_pointer(&conn, root, 6, 0, cx, cy) {
                    let _ = x11_fake_pointer(&conn, root, 5, btn, cx, cy);
                    return Err(e);
                }
                let _ = conn.flush();
                std::thread::sleep(Duration::from_millis(step_delay));
            }
            x11_fake_pointer(&conn, root, 5, btn, tx.round() as i16, ty.round() as i16)?;
            drop(mods_guard);
            let _ = conn.flush();
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "x11_xtest".into(),
                message: "Drag delivered via X11 XTest.".into(),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }
    Err(DesktopError::not_supported(
        "Drag requires `ydotool` or `dotool` on Wayland, or an active X11 session.",
    ))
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
    ensure_display_session()?;
    let win = resolve_live_window(params.window_id, &params.app)?;
    if cfg.safety_mode.is_active() {
        check_sensitive_linux(win.pid, &win.class_name, &win.title, cfg, false)?;
        let exe = read_proc_exe(win.pid);
        let is_term = safety::is_terminal_context("", &win.class_name, &exe);
        safety::check_type_text(&params.text, is_term, params.confirm)?;
        if params.submit && !params.confirm && (cfg.safety_mode.is_strict() || is_term) {
            return Err(DesktopError::perm_denied(
                "[SafetyGate] Confirmation required (retry with `confirm: true`): `submit: true` presses Return after typing and may submit/execute.",
            ));
        }
    } else {
        check_sensitive_linux(win.pid, &win.class_name, &win.title, cfg, false)?;
    }
    let mut target_atspi_obj: Option<ObjRef> = None;
    if params.element_index.is_some() || params.element_id.is_some() {
        if let Some(cached) = params
            .window_id
            .and_then(|wid| session.get_by_window_id(wid))
            .or_else(|| session.get(&params.app))
        {
            if let Ok(rec) = lookup_cached_linux_element(
                &cached,
                params.element_index,
                params.element_id.as_deref(),
            ) {
                if let Some(obj) = lookup_atspi_obj(cached.window_id, &rec.element_id) {
                    let _ = with_atspi_source(|src| src.grab_focus(&obj));
                    target_atspi_obj = Some(obj);
                }
            }
        }
    }

    let send_linux_key = |spec: &str| -> Result<(), DesktopError> {
        let p = PressKeyParams {
            app: params.app.clone(),
            window_id: Some(win.window_id),
            key: spec.to_string(),
            key_method: params.key_method.clone(),
            confirm: true,
        };
        let mut no_gate = cfg.clone();
        no_gate.safety_mode = safety::SafetyMode::Off;
        press_key(&p, &no_gate, session).map(|_| ())
    };

    if params.clear_first {
        send_linux_key("Ctrl+A")?;
        std::thread::sleep(Duration::from_millis(20));
        send_linux_key("BackSpace")?;
        std::thread::sleep(Duration::from_millis(25));
    }

    let want_paste = params.input_mode.trim().eq_ignore_ascii_case("paste");
    let via_label = if want_paste {
        let saved_clip = clipboard_op(
            &crate::backend::ClipboardParams {
                action: "read".into(),
                text: None,
            },
            &DesktopConfig {
                safety_mode: safety::SafetyMode::Off,
                ..cfg.clone()
            },
        )
        .ok();
        clipboard_op(
            &crate::backend::ClipboardParams {
                action: "write".into(),
                text: Some(params.text.clone()),
            },
            cfg,
        )?;
        let paste_res = send_linux_key("Ctrl+V");
        std::thread::sleep(Duration::from_millis(60));
        if let Some(prev_txt) = saved_clip {
            let _ = clipboard_op(
                &crate::backend::ClipboardParams {
                    action: "write".into(),
                    text: Some(prev_txt),
                },
                cfg,
            );
        }
        paste_res?;
        "clipboard_paste"
    } else if is_wayland_session() {
        if run_cli_tool("wtype", &["--", &params.text]).is_ok() {
            "wtype"
        } else if run_cli_tool("ydotool", &["type", "--", &params.text]).is_ok() {
            "ydotool"
        } else if wayland_dotool_type(&params.text).is_ok() {
            "dotool"
        } else if run_cli_tool("wlrctl", &["keyboard", "type", &params.text]).is_ok() {
            "wlrctl"
        } else if target_atspi_obj.as_ref().is_some_and(|obj| {
            with_atspi_source(|src| src.insert_text_at_caret(obj, &params.text)).is_ok()
        }) {
            "atspi_insert_text"
        } else if wayland_portal_type_text(&params.text).is_ok() {
            "portal_remote_desktop"
        } else if has_x11()
            && run_cli_tool("xdotool", &["type", "--delay", "2", "--", &params.text]).is_ok()
        {
            "xdotool"
        } else if has_x11() && x11_xtest_type_ascii(&params.text).is_ok() {
            "x11_xtest"
        } else {
            return Err(DesktopError::not_supported(
                "Typing on Wayland requires `wtype`, `ydotool`, `dotool`, `wlrctl`, XDG RemoteDesktop Portal, or `input_mode: \"paste\"` with `wl-copy`.",
            ));
        }
    } else if run_cli_tool("xdotool", &["type", "--delay", "2", "--", &params.text]).is_ok() {
        "xdotool"
    } else if has_x11() && x11_xtest_type_ascii(&params.text).is_ok() {
        "x11_xtest"
    } else if run_cli_tool("ydotool", &["type", "--", &params.text]).is_ok() {
        "ydotool"
    } else if wayland_dotool_type(&params.text).is_ok() {
        "dotool"
    } else if target_atspi_obj.as_ref().is_some_and(|obj| {
        with_atspi_source(|src| src.insert_text_at_caret(obj, &params.text)).is_ok()
    }) {
        "atspi_insert_text"
    } else {
        return Err(DesktopError::not_supported(
            "`xdotool`, `ydotool`, or `dotool` is required for non-ASCII type_text on Linux",
        ));
    };

    if params.submit {
        std::thread::sleep(Duration::from_millis(25));
        send_linux_key("Return")?;
    }
    let verified = if !params.submit {
        target_atspi_obj.as_ref().is_some_and(|obj| {
            std::thread::sleep(Duration::from_millis(25));
            with_atspi_source(|src| Ok(src.text(obj, 2000)))
                .ok()
                .flatten()
                .is_some_and(|cur| cur.contains(&params.text))
        })
    } else {
        false
    };
    Ok(ActionReceipt {
        delivery: if verified {
            DeliveryStatus::DeliveredVerified
        } else {
            DeliveryStatus::DeliveredUnverified
        },
        via: if params.submit {
            format!("{via_label}+submit")
        } else {
            via_label.into()
        },
        message: if params.submit {
            format!(
                "Typed {} char(s) via {via_label} and pressed Return on Linux.",
                params.text.chars().count()
            )
        } else {
            format!(
                "Typed {} char(s) via {via_label} on Linux.",
                params.text.chars().count()
            )
        },
        window_id: win.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: params.submit,
        settle_after_action: false,
    })
}

pub fn press_key(
    params: &PressKeyParams,
    cfg: &DesktopConfig,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let parsed = parse_key_spec(&params.key)?;
    let win = resolve_live_window(params.window_id, &params.app)?;
    if cfg.safety_mode.is_active() {
        check_sensitive_linux(win.pid, &win.class_name, &win.title, cfg, false)?;
        let exe = read_proc_exe(win.pid);
        let is_term = safety::is_terminal_context("", &win.class_name, &exe);
        safety::check_shortcut_exfiltration(&parsed, is_term, cfg.safety_mode, params.confirm)?;
        if cfg.safety_mode.is_strict() {
            safety::check_press_key(&parsed, None, Some(&win.title), params.confirm)?;
        }
    }
    let keysym = to_x11_keysym_code(parsed.key).ok_or_else(|| {
        DesktopError::invalid_args(format!("No X11 keysym mapping for `{}`", params.key))
    })?;

    if is_wayland_session() {
        if wayland_ydotool_key(&parsed).is_ok() {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "ydotool".into(),
                message: format!("Pressed `{}` via Wayland ydotool.", params.key),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: true,
                settle_after_action: false,
            });
        }
        if wayland_dotool_key(&parsed).is_ok() {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "dotool".into(),
                message: format!("Pressed `{}` via Wayland dotool.", params.key),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: true,
                settle_after_action: false,
            });
        }
        if wayland_wtype_key(&parsed).is_ok() {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "wtype".into(),
                message: format!("Pressed `{}` via Wayland wtype.", params.key),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: true,
                settle_after_action: false,
            });
        }
        if wayland_portal_press_key(&parsed).is_ok() {
            return Ok(ActionReceipt {
                delivery: DeliveryStatus::DeliveredUnverified,
                via: "portal_remote_desktop".into(),
                message: format!("Pressed `{}` via Wayland RemoteDesktop Portal.", params.key),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: true,
                settle_after_action: false,
            });
        }
    }

    if has_x11() {
        if let Ok((conn, _)) = x11_connect() {
            if let Some((kc, needs_shift)) = x11_keysym_to_keycode_with_shift(&conn, keysym) {
                let mut mods = parsed.modifiers.clone();
                if needs_shift && !mods.contains(&Modifier::Shift) {
                    mods.push(Modifier::Shift);
                }
                let mods_guard = X11ModifiersGuard::press(&conn, &mods)?;
                x11_fake_key(&conn, kc, true)?;
                x11_fake_key(&conn, kc, false)?;
                drop(mods_guard);
                let _ = conn.flush();
                return Ok(ActionReceipt {
                    delivery: DeliveryStatus::DeliveredUnverified,
                    via: "x11_xtest".into(),
                    message: format!("Pressed `{}` via X11 XTest.", params.key),
                    window_id: win.window_id,
                    pre_action_tree_hash: None,
                    allow_hash_verification: true,
                    settle_after_action: false,
                });
            }
        }
    }

    let xdo_key = to_x11_keysym(&parsed).unwrap_or_else(|| params.key.clone());
    run_cli_tool("xdotool", &["key", &xdo_key]).map_err(|_| {
        DesktopError::not_supported(
            "Key press requires `ydotool`, `dotool`, or `wtype` on Wayland, or X11/`xdotool`.",
        )
    })?;
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Pressed `{}` via xdotool.", params.key),
        window_id: win.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn set_value(
    params: &SetValueParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let cached = params
        .window_id
        .and_then(|wid| session.get_by_window_id(wid))
        .or_else(|| session.get(&params.app))
        .ok_or_else(|| {
            DesktopError::stale("Call `get_app_state` first before set_value on Linux.")
        })?;
    check_sensitive_linux(cached.pid, &cached.app_name, &cached.app_name, cfg, false)?;
    let rec = lookup_cached_linux_element(
        &cached,
        params.element_index,
        params.element_id.as_deref(),
    )?;
    if cfg.safety_mode.is_active() {
        if !params.value.is_empty() {
            let exe = read_proc_exe(cached.pid);
            let is_term = safety::is_terminal_context(&rec.role, &rec.class_name, &exe);
            safety::check_type_text(&params.value, is_term, params.confirm)?;
        }
        if cfg.safety_mode.is_strict() {
            safety::check_target_element(&rec.role, &rec.name, &cached.app_name, params.confirm)?;
        }
    }
    let obj = lookup_atspi_obj(cached.window_id, &rec.element_id).ok_or_else(|| {
        DesktopError::stale("AT-SPI2 object reference not cached; call `get_app_state`.")
    })?;
    with_atspi_source(|src| src.set_text(&obj, &params.value)).map_err(|_| {
        DesktopError::not_supported(format!(
            "Element [{}] ({}, \"{}\") does not support AT-SPI EditableText or Value. Use `query_elements` with `role: \"entry\"`, `\"text\"`, or `\"spin button\"` to find an editable input node, or click the element and use `type_text` instead.",
            rec.index, rec.role, rec.name
        ))
    })?;
    let verified = with_atspi_source(|src| Ok(src.text(&obj, 2000)))
        .ok()
        .flatten()
        .is_some_and(|cur| cur == params.value)
        || (params.value.is_empty()
            && with_atspi_source(|src| Ok(src.text(&obj, 16)))
                .ok()
                .flatten()
                .is_none());
    Ok(ActionReceipt {
        delivery: if verified {
            DeliveryStatus::DeliveredVerified
        } else {
            DeliveryStatus::DeliveredUnverified
        },
        via: "atspi_value".into(),
        message: format!("Set value on [{}] {} via AT-SPI2.", rec.index, rec.role),
        window_id: cached.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

fn wayland_focus_window(win: &WindowInfo) -> Option<&'static str> {
    match current_compositor() {
        LinuxCompositor::Hyprland => {
            let addr = format!("address:0x{:x}", win.window_id);
            if run_cli_tool("hyprctl", &["dispatch", "focuswindow", &addr]).is_ok() {
                return Some("hyprctl");
            }
        }
        LinuxCompositor::Sway => {
            let cmd = format!("[con_id={}] focus", win.window_id);
            if run_cli_tool("swaymsg", &[&cmd]).is_ok() {
                return Some("swaymsg");
            }
        }
        LinuxCompositor::Niri => {
            let id_s = win.window_id.to_string();
            if run_cli_tool("niri", &["msg", "action", "focus-window", "--id", &id_s]).is_ok() {
                return Some("niri");
            }
        }
        LinuxCompositor::Kde
            if !win.title.is_empty()
                && run_cli_tool("kdotool", &["search", "--name", &win.title, "windowactivate"])
                    .is_ok() =>
        {
            return Some("kdotool");
        }
        _ => {}
    }
    if let Some(frame_obj) = lookup_atspi_window_frame(win.window_id) {
        if with_atspi_source(|src| src.grab_focus(&frame_obj)).is_ok() {
            return Some("atspi_focus");
        }
    }
    if !win.class_name.is_empty() {
        let app_arg = format!("app_id:{}", win.class_name);
        if run_cli_tool("wlrctl", &["toplevel", "focus", &app_arg]).is_ok() {
            return Some("wlrctl");
        }
    }
    None
}

pub fn focus_window(
    params: &FocusWindowParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let win = resolve_live_window(params.window_id, &params.app)?;
    if is_wayland_session() {
        if let Some(via) = wayland_focus_window(&win) {
            return Ok(ActionReceipt {
                delivery: if active_window_id() == Some(win.window_id) {
                    DeliveryStatus::DeliveredVerified
                } else {
                    DeliveryStatus::DeliveredUnverified
                },
                via: via.into(),
                message: format!("Focused `{}` via {via}.", win.title),
                window_id: win.window_id,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }
    if has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            let root = conn.setup().roots[screen_num].root;
            if let Ok(atom) = intern_atom(&conn, "_NET_ACTIVE_WINDOW") {
                let ev = xproto::ClientMessageEvent::new(
                    32,
                    win.window_id as u32,
                    atom,
                    [1, x11rb::CURRENT_TIME, 0, 0, 0],
                );
                let _ = conn.send_event(
                    false,
                    root,
                    xproto::EventMask::SUBSTRUCTURE_REDIRECT | xproto::EventMask::SUBSTRUCTURE_NOTIFY,
                    ev,
                );
                let _ = conn.set_input_focus(InputFocus::PARENT, win.window_id as u32, x11rb::CURRENT_TIME);
                let _ = conn.flush();
                return Ok(ActionReceipt {
                    delivery: if active_window_id() == Some(win.window_id) {
                        DeliveryStatus::DeliveredVerified
                    } else {
                        DeliveryStatus::DeliveredUnverified
                    },
                    via: "x11".into(),
                    message: format!("Focused `{}` via X11.", win.title),
                    window_id: win.window_id,
                    pre_action_tree_hash: None,
                    allow_hash_verification: false,
                    settle_after_action: false,
                });
            }
        }
    }
    let wid_arg = format!("0x{:x}", win.window_id);
    run_cli_tool("wmctrl", &["-i", "-a", &wid_arg])?;
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "wmctrl".into(),
        message: format!("Focused `{}`.", win.title),
        window_id: win.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn capture_screen(
    params: &CaptureScreenParams,
    session: &SessionStore,
) -> Result<ScreenCapture, DesktopError> {
    let layout = list_displays()?;
    let (display_id, bounds, scale_factor, displays) = match params
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => (
            "all".to_string(),
            layout.virtual_bounds,
            1.0,
            layout.displays.clone(),
        ),
        Some(d) if d.eq_ignore_ascii_case("all") => (
            "all".to_string(),
            layout.virtual_bounds,
            1.0,
            layout.displays.clone(),
        ),
        Some(d) => {
            let info = resolve_display_id(&layout, d)?.clone();
            (info.id.clone(), info.bounds, info.scale_factor, vec![info])
        }
    };

    let effective_region: Option<Rect> = if let Some(ref spec) = params.region_spec {
        let cached_meta = spec
            .screenshot_id
            .as_deref()
            .and_then(|sid| session.get_screen_screenshot(sid))
            .map(|c| c.image_meta);
        Some(resolve_region_to_local_pixels(
            spec,
            bounds,
            cached_meta.as_deref(),
        )?)
    } else {
        params.region
    };

    let (screenshot_base64, image_meta) = capture_region_encoded(
        bounds,
        None,
        false,
        params.private_app.as_deref(),
        params.max_image_edge,
        params.image_format,
        params.max_image_bytes,
        effective_region,
        &[],
        None,
    )?;

    let unchanged = params.only_if_changed
        && !image_meta.image_hash.is_empty()
        && params.since_image_hash.as_deref() == Some(image_meta.image_hash.as_str());

    if !unchanged {
        session.put_screen_screenshot(bounds, Arc::new(image_meta.clone()));
    }

    Ok(ScreenCapture {
        display_id,
        bounds,
        scale_factor,
        displays,
        image_meta,
        screenshot_base64: if unchanged {
            String::new()
        } else {
            screenshot_base64
        },
        unchanged,
    })
}

pub fn element_at_point(
    params: &ElementAtPointParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ElementAtPointResult, DesktopError> {
    ensure_display_session()?;
    let target_win = if params.window_id.is_some()
        || params
            .app
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
    {
        let w = resolve_live_window(params.window_id, params.app.as_deref().unwrap_or(""))?;
        check_sensitive_linux(w.pid, &w.class_name, &w.title, cfg, true)?;
        Some(w)
    } else {
        None
    };

    let (sx, sy) = match target_win.as_ref() {
        Some(w) => {
            let cached_meta = params
                .screenshot_id
                .as_deref()
                .and_then(|sid| session.get_screenshot(sid))
                .and_then(|c| c.image_meta)
                .or_else(|| session.get_by_window_id(w.window_id).and_then(|c| c.image_meta));
            resolve_point_to_screen(
                params.x,
                params.y,
                params.coord_space,
                params.screenshot_id.as_deref(),
                w.bounds,
                cached_meta.as_deref(),
            )?
        }
        None => {
            if params.coord_space == CoordSpace::Screen {
                if !params.x.is_finite() || !params.y.is_finite() {
                    return Err(DesktopError::invalid_args(
                        "Coordinates `x` and `y` must be finite numbers",
                    ));
                }
                (params.x, params.y)
            } else {
                let layout = list_displays()?;
                let cached_meta = params
                    .screenshot_id
                    .as_deref()
                    .and_then(|sid| session.get_screen_screenshot(sid))
                    .map(|c| c.image_meta);
                resolve_point_to_screen(
                    params.x,
                    params.y,
                    params.coord_space,
                    params.screenshot_id.as_deref(),
                    layout.virtual_bounds,
                    cached_meta.as_deref(),
                )?
            }
        }
    };

    // Determine topmost visible (non-minimized / current-desktop) window at (sx, sy).
    let all_wins = parse_wmctrl_windows().unwrap_or_default();
    let topmost = all_wins
        .iter()
        .rev()
        .find(|w| {
            !w.is_minimized
                && sx >= w.bounds.x
                && sx < w.bounds.x + w.bounds.width
                && sy >= w.bounds.y
                && sy < w.bounds.y + w.bounds.height
        })
        .cloned();
    let (is_occluded, occluding_window_title, occluding_pid) = match (&target_win, &topmost) {
        (Some(tw), Some(top)) if top.window_id != tw.window_id && top.pid != tw.pid => (
            true,
            (!top.title.is_empty()).then_some(top.title.clone()),
            (top.pid != 0).then_some(top.pid),
        ),
        _ => (false, None, None),
    };
    let hit_win = topmost.or(target_win);
    if let Some(ref hw) = hit_win {
        check_sensitive_linux(hw.pid, &hw.class_name, &hw.title, cfg, true)?;
    }

    // Try AT-SPI2 Component.GetAccessibleAtPoint first, falling back to smallest bounding cached element.
    let mut hit_el: Option<ElementRecord> = None;
    if let Some(ref hw) = hit_win {
        if let Ok(found) = with_atspi_source(|src| {
            let mut found_el = None;
            if let Ok(apps) = src.apps() {
                for app_obj in apps {
                    if src.pid(&app_obj.bus) != Some(hw.pid) {
                        continue;
                    }
                    if let Ok(frames) = src.children(&app_obj) {
                        for frame in frames {
                            let mut cur = frame;
                            for _ in 0..16 {
                                let Some(next) = src.accessible_at_point(
                                    &cur,
                                    sx.round() as i32,
                                    sy.round() as i32,
                                ) else {
                                    break;
                                };
                                if next == cur {
                                    break;
                                }
                                cur = next;
                            }
                            if let Ok(info) = src.info(&cur) {
                                let is_pw = info.is_password();
                                let role =
                                    crate::atspi_core::normalize_atspi_role(&info.role_name, is_pw)
                                        .to_string();
                                let raw_name = if !info.name.trim().is_empty() {
                                    &info.name
                                } else {
                                    &info.description
                                };
                                let name = crate::model::limit_text(
                                    &crate::model::redact_secrets_in_text(raw_name),
                                    TextLimit::Default500,
                                );
                                let digest = crate::model::name_digest(&name);
                                let bounds = info.extents.and_then(|[x, y, w, h]| {
                                    (w > 0 && h > 0).then_some(Rect {
                                        x: x as f64,
                                        y: y as f64,
                                        width: w as f64,
                                        height: h as f64,
                                    })
                                });
                                let actions = if !is_pw && info.has_iface("Action") {
                                    src.actions(&cur)
                                } else {
                                    Vec::new()
                                };
                                found_el = Some(ElementRecord {
                                    index: 0,
                                    element_id: crate::model::compute_logical_element_id(
                                        &role, "", &digest, 1,
                                    ),
                                    runtime_id: vec![],
                                    automation_id: String::new(),
                                    name,
                                    name_digest: digest,
                                    role,
                                    class_name: String::new(),
                                    value: if is_pw {
                                        Some("[REDACTED]".into())
                                    } else {
                                        None
                                    },
                                    is_enabled: crate::atspi_core::has_state(
                                        &info.states,
                                        crate::atspi_core::state::ENABLED,
                                    ),
                                    is_focused: crate::atspi_core::has_state(
                                        &info.states,
                                        crate::atspi_core::state::FOCUSED,
                                    ),
                                    is_password: is_pw,
                                    toggle_state: None,
                                    expand_state: None,
                                    is_selected: crate::atspi_core::has_state(
                                        &info.states,
                                        crate::atspi_core::state::SELECTED,
                                    )
                                    .then_some(true),
                                    is_read_only: crate::atspi_core::has_state(
                                        &info.states,
                                        crate::atspi_core::state::READ_ONLY,
                                    )
                                    .then_some(true),
                                    is_offscreen: !crate::atspi_core::has_state(
                                        &info.states,
                                        crate::atspi_core::state::SHOWING,
                                    ),
                                    native_hwnd: 0,
                                    window_hwnd: hw.window_id,
                                    bounds,
                                    actions,
                                });
                                break;
                            }
                        }
                    }
                    if found_el.is_some() {
                        break;
                    }
                }
            }
            Ok(found_el)
        }) {
            hit_el = found;
        }
        if let Some(cached) = session.get_by_window_id(hw.window_id) {
            if let Some(ref mut el) = hit_el {
                if let Some(m) = cached
                    .elements
                    .iter()
                    .find(|e| e.role == el.role && e.name_digest == el.name_digest)
                {
                    el.index = m.index;
                    el.element_id = m.element_id.clone();
                }
            } else {
                hit_el = cached
                    .elements
                    .iter()
                    .filter(|e| {
                        e.bounds.is_some_and(|b| {
                            sx >= b.x
                                && sx <= b.x + b.width
                                && sy >= b.y
                                && sy <= b.y + b.height
                        })
                    })
                    .min_by(|a, b| {
                        let aa = a.bounds.map(|r| r.width * r.height).unwrap_or(f64::INFINITY);
                        let ba = b.bounds.map(|r| r.width * r.height).unwrap_or(f64::INFINITY);
                        aa.partial_cmp(&ba).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .cloned();
            }
        }
    }

    Ok(ElementAtPointResult {
        screen_x: sx,
        screen_y: sy,
        window_id: hit_win.as_ref().map(|w| w.window_id),
        pid: hit_win.as_ref().map(|w| w.pid),
        app_name: hit_win.as_ref().map(|w| read_proc_exe(w.pid)),
        is_occluded,
        occluding_window_title,
        occluding_pid,
        element: hit_el,
    })
}

pub fn get_focused_element(
    params: &FocusedElementParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<FocusedElementResult, DesktopError> {
    ensure_display_session()?;
    let win = if params.window_id.is_some()
        || params
            .app
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
    {
        resolve_live_window(params.window_id, params.app.as_deref().unwrap_or(""))?
    } else {
        let active = active_window_id();
        let all = parse_wmctrl_windows()?;
        all.into_iter()
            .find(|w| active == Some(w.window_id) || w.is_focused)
            .ok_or_else(|| DesktopError::state_unavailable("No active focused window on Linux"))?
    };
    check_sensitive_linux(win.pid, &win.class_name, &win.title, cfg, true)?;
    let start_time = read_proc_start_time(win.pid);
    let mut focused_el: Option<ElementRecord> = None;
    let mut selected_text: Option<String> = None;
    let mut caret_rect: Option<Rect> = None;

    if let Ok(walked) = with_atspi_source(|src| {
        walk_atspi_app_ext(
            src,
            win.pid,
            start_time,
            &read_proc_start_time,
            win.window_id,
            win.bounds,
            48,
            1200,
            TextLimit::Default500,
            false,
        )
    }) {
        selected_text = walked.selected_text;
        caret_rect = walked.caret_rect;
        focused_el = walked.elements.into_iter().find(|e| e.is_focused);
    }
    if focused_el.is_none() {
        if let Some(cached) = session.get_by_window_id(win.window_id) {
            focused_el = cached.elements.iter().find(|e| e.is_focused).cloned();
        }
    }
    Ok(FocusedElementResult {
        app_name: Some(read_proc_exe(win.pid)),
        pid: Some(win.pid),
        window_id: Some(win.window_id),
        element: focused_el,
        selected_text,
        caret_rect,
    })
}

pub fn move_window(
    params: &MoveWindowParams,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let win = resolve_live_window(params.window_id, &params.app)?;
    let (tx, ty) = if let Some(ref d_query) = params.display {
        let layout = list_displays()?;
        let disp = resolve_display_id(&layout, d_query)?;
        (
            disp.work_area.x.round() as i32 + params.x.unwrap_or(0),
            disp.work_area.y.round() as i32 + params.y.unwrap_or(0),
        )
    } else {
        (
            params.x.unwrap_or_else(|| win.bounds.x.round() as i32),
            params.y.unwrap_or_else(|| win.bounds.y.round() as i32),
        )
    };
    if is_wayland_session() {
        match current_compositor() {
            LinuxCompositor::Hyprland => {
                let addr = format!("address:0x{:x}", win.window_id);
                let mv = format!("exact {tx} {ty},{addr}");
                let moved = run_cli_tool("hyprctl", &["dispatch", "movewindowpixel", &mv]).is_ok();
                let resized = if let (Some(w), Some(h)) = (params.width, params.height) {
                    let rs = format!("exact {} {},{addr}", w.max(60), h.max(60));
                    run_cli_tool("hyprctl", &["dispatch", "resizewindowpixel", &rs]).is_ok()
                } else {
                    false
                };
                if moved || resized {
                    let updated =
                        resolve_live_window(Some(win.window_id), &params.app).unwrap_or(win);
                    session.update_window_bounds(updated.window_id, updated.bounds);
                    return Ok(ActionReceipt {
                        delivery: DeliveryStatus::DeliveredVerified,
                        via: "hyprctl".into(),
                        message: format!(
                            "Moved `{}` via Hyprland to ({:.0}, {:.0}, {:.0}x{:.0}).",
                            updated.title,
                            updated.bounds.x,
                            updated.bounds.y,
                            updated.bounds.width,
                            updated.bounds.height
                        ),
                        window_id: updated.window_id,
                        pre_action_tree_hash: None,
                        allow_hash_verification: false,
                        settle_after_action: false,
                    });
                }
            }
            LinuxCompositor::Sway => {
                let mut parts = vec![format!("move position {tx} px {ty} px")];
                if let (Some(w), Some(h)) = (params.width, params.height) {
                    parts.push(format!("resize set {} px {} px", w.max(60), h.max(60)));
                }
                let cmd = format!("[con_id={}] {}", win.window_id, parts.join(", "));
                if run_cli_tool("swaymsg", &[&cmd]).is_ok() {
                    let updated =
                        resolve_live_window(Some(win.window_id), &params.app).unwrap_or(win);
                    session.update_window_bounds(updated.window_id, updated.bounds);
                    return Ok(ActionReceipt {
                        delivery: DeliveryStatus::DeliveredVerified,
                        via: "swaymsg".into(),
                        message: format!("Moved `{}` via Sway.", updated.title),
                        window_id: updated.window_id,
                        pre_action_tree_hash: None,
                        allow_hash_verification: false,
                        settle_after_action: false,
                    });
                }
            }
            LinuxCompositor::Kde if !win.title.is_empty() => {
                let xs = tx.to_string();
                let ys = ty.to_string();
                let moved = run_cli_tool(
                    "kdotool",
                    &["search", "--name", &win.title, "windowmove", &xs, &ys],
                )
                .is_ok();
                if moved {
                    if let (Some(w), Some(h)) = (params.width, params.height) {
                        let ws = w.max(60).to_string();
                        let hs = h.max(60).to_string();
                        let _ = run_cli_tool(
                            "kdotool",
                            &["search", "--name", &win.title, "windowsize", &ws, &hs],
                        );
                    }
                    let updated =
                        resolve_live_window(Some(win.window_id), &params.app).unwrap_or(win);
                    session.update_window_bounds(updated.window_id, updated.bounds);
                    return Ok(ActionReceipt {
                        delivery: DeliveryStatus::DeliveredUnverified,
                        via: "kdotool".into(),
                        message: format!("Moved `{}` via KDE kdotool.", updated.title),
                        window_id: updated.window_id,
                        pre_action_tree_hash: None,
                        allow_hash_verification: false,
                        settle_after_action: false,
                    });
                }
            }
            _ => {}
        }
    }
    if has_x11() {
        if let Ok((conn, _)) = x11_connect() {
            let mut aux = ConfigureWindowAux::new().x(tx).y(ty);
            if let Some(w) = params.width {
                aux = aux.width(w.max(60) as u32);
            }
            if let Some(h) = params.height {
                aux = aux.height(h.max(60) as u32);
            }
            if conn.configure_window(win.window_id as u32, &aux).is_ok() {
                let _ = conn.flush();
                let updated = resolve_live_window(Some(win.window_id), &params.app).unwrap_or(win);
                session.update_window_bounds(updated.window_id, updated.bounds);
                return Ok(ActionReceipt {
                    delivery: DeliveryStatus::DeliveredVerified,
                    via: "x11_configure".into(),
                    message: format!(
                        "Moved `{}` to ({:.0}, {:.0}, {:.0}x{:.0}).",
                        updated.title,
                        updated.bounds.x,
                        updated.bounds.y,
                        updated.bounds.width,
                        updated.bounds.height
                    ),
                    window_id: updated.window_id,
                    pre_action_tree_hash: None,
                    allow_hash_verification: false,
                    settle_after_action: false,
                });
            }
        }
    }
    let wid_arg = format!("0x{:x}", win.window_id);
    let tw = params.width.unwrap_or(-1);
    let th = params.height.unwrap_or(-1);
    let spec = format!("0,{tx},{ty},{tw},{th}");
    run_cli_tool("wmctrl", &["-i", "-r", &wid_arg, "-e", &spec])?;
    let updated = resolve_live_window(Some(win.window_id), &params.app).unwrap_or(win);
    session.update_window_bounds(updated.window_id, updated.bounds);
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "wmctrl".into(),
        message: format!("Moved `{}` via wmctrl.", updated.title),
        window_id: updated.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn clear_overlays() {
    OVERLAY_GEN.fetch_add(1, Ordering::SeqCst);
}

pub fn annotate_screen(
    params: &AnnotateParams,
    session: &SessionStore,
) -> Result<String, DesktopError> {
    if params.action == AnnotateAction::Clear {
        OVERLAY_GEN.fetch_add(1, Ordering::SeqCst);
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
                    if let Ok(rec) = lookup_cached_linux_element(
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
        let to_point = if let (Some(tx), Some(ty)) = (item.to_x, item.to_y) {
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
            to_point,
            label: item.label.clone(),
            step: item.step,
            color: parse_color_bgra(item.color.as_deref()),
        });
    }
    let Some((ox, oy, canvas)) = render_annotations(&resolved) else {
        return Err(DesktopError::invalid_args("No drawable annotations"));
    };
    let my_gen = OVERLAY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let duration_ms = params.duration_ms.clamp(250, 30_000);

    if has_x11() {
        std::thread::Builder::new()
            .name("waystone-desktop-overlay-x11".into())
            .spawn(move || {
                let Ok((conn, screen_num)) = RustConnection::connect(None) else {
                    return;
                };
                let scr = &conn.setup().roots[screen_num];
                let Ok(win) = conn.generate_id() else {
                    return;
                };
                let aux = CreateWindowAux::new().override_redirect(1);
                if conn
                    .create_window(
                        scr.root_depth,
                        win,
                        scr.root,
                        ox as i16,
                        oy as i16,
                        canvas.width as u16,
                        canvas.height as u16,
                        0,
                        WindowClass::INPUT_OUTPUT,
                        scr.root_visual,
                        &aux,
                    )
                    .is_err()
                {
                    return;
                }
                if conn.xfixes_query_version(5, 0).is_ok() {
                    if let Ok(region) = conn.generate_id() {
                        if conn.xfixes_create_region(region, &[]).is_ok() {
                            let _ = conn.xfixes_set_window_shape_region(
                                win,
                                shape::SK::INPUT,
                                0,
                                0,
                                region,
                            );
                            let _ = conn.xfixes_destroy_region(region);
                        }
                    }
                }
                let _ = conn.map_window(win);
                if let Ok(gc) = conn.generate_id() {
                    if conn.create_gc(gc, win, &CreateGCAux::new()).is_ok() {
                        let _ = conn.put_image(
                            X11ImageFormat::Z_PIXMAP,
                            win,
                            gc,
                            canvas.width as u16,
                            canvas.height as u16,
                            0,
                            0,
                            0,
                            scr.root_depth,
                            &canvas.bgra,
                        );
                        let _ = conn.free_gc(gc);
                    }
                }
                let _ = conn.flush();
                let deadline = Instant::now() + Duration::from_millis(duration_ms);
                while Instant::now() < deadline && OVERLAY_GEN.load(Ordering::SeqCst) == my_gen {
                    std::thread::sleep(Duration::from_millis(30));
                }
                let _ = conn.destroy_window(win);
                let _ = conn.flush();
            })
            .map_err(|e| DesktopError::action_failed(format!("Overlay thread failed: {e}")))?;
    }
    Ok(format!(
        "Rendered {} annotation(s) on-screen for {}ms.",
        resolved.len(),
        duration_ms
    ))
}

fn x11_send_ewmh_client_msg(
    conn: &RustConnection,
    root: u32,
    win_id: u32,
    atom_name: &str,
    data: [u32; 5],
) -> Result<(), DesktopError> {
    let atom = intern_atom(conn, atom_name)?;
    let ev = xproto::ClientMessageEvent::new(32, win_id, atom, data);
    conn.send_event(
        false,
        root,
        xproto::EventMask::SUBSTRUCTURE_REDIRECT | xproto::EventMask::SUBSTRUCTURE_NOTIFY,
        ev,
    )
    .map_err(|e| DesktopError::action_failed(format!("X11 send_event {atom_name} failed: {e}")))?;
    let _ = conn.flush();
    Ok(())
}

fn wayland_manage_window(win: &WindowInfo, action: &str) -> Option<&'static str> {
    match current_compositor() {
        LinuxCompositor::Hyprland => {
            let addr = format!("address:0x{:x}", win.window_id);
            let ok = match action {
                "close" => run_cli_tool("hyprctl", &["dispatch", "closewindow", &addr]).is_ok(),
                "maximize" => {
                    let _ = run_cli_tool("hyprctl", &["dispatch", "focuswindow", &addr]);
                    run_cli_tool("hyprctl", &["dispatch", "fullscreen", "1"]).is_ok()
                }
                "restore" => {
                    let _ = run_cli_tool("hyprctl", &["dispatch", "focuswindow", &addr]);
                    run_cli_tool("hyprctl", &["dispatch", "fullscreen", "0"]).is_ok()
                }
                "minimize" => {
                    let arg = format!("special:minimized,{addr}");
                    run_cli_tool("hyprctl", &["dispatch", "movetoworkspacesilent", &arg]).is_ok()
                }
                _ => false,
            };
            ok.then_some("hyprctl")
        }
        LinuxCompositor::Sway => {
            let cmd = match action {
                "close" => format!("[con_id={}] kill", win.window_id),
                "maximize" => format!("[con_id={}] fullscreen enable", win.window_id),
                "restore" => format!("[con_id={}] fullscreen disable", win.window_id),
                "minimize" => format!("[con_id={}] move scratchpad", win.window_id),
                _ => return None,
            };
            run_cli_tool("swaymsg", &[&cmd]).is_ok().then_some("swaymsg")
        }
        LinuxCompositor::Niri => {
            let id_s = win.window_id.to_string();
            let ok = match action {
                "close" => {
                    run_cli_tool("niri", &["msg", "action", "close-window", "--id", &id_s]).is_ok()
                }
                "maximize" => {
                    let _ = run_cli_tool("niri", &["msg", "action", "focus-window", "--id", &id_s]);
                    run_cli_tool("niri", &["msg", "action", "maximize-column"]).is_ok()
                }
                _ => false,
            };
            ok.then_some("niri")
        }
        LinuxCompositor::Kde => {
            if win.title.is_empty() {
                return None;
            }
            let sub = match action {
                "minimize" => "windowminimize",
                "close" => "windowclose",
                "restore" => "windowactivate",
                _ => return None,
            };
            run_cli_tool("kdotool", &["search", "--name", &win.title, sub])
                .is_ok()
                .then_some("kdotool")
        }
        LinuxCompositor::Wlroots => {
            if win.class_name.is_empty() {
                return None;
            }
            let sub = match action {
                "minimize" => "minimize",
                "maximize" => "maximize",
                "restore" => "unmaximize",
                "close" => "close",
                _ => return None,
            };
            let app_arg = format!("app_id:{}", win.class_name);
            run_cli_tool("wlrctl", &["toplevel", sub, &app_arg])
                .is_ok()
                .then_some("wlrctl")
        }
        _ => None,
    }
}

fn x11_manage_window(win: &WindowInfo, action: &str) -> Result<(), DesktopError> {
    let (conn, screen_num) = x11_connect()?;
    let root = conn.setup().roots[screen_num].root;
    let wid = win.window_id as u32;
    match action {
        "minimize" => {
            // ICCCM WM_CHANGE_STATE = IconicState (3)
            x11_send_ewmh_client_msg(&conn, root, wid, "WM_CHANGE_STATE", [3, 0, 0, 0, 0])
        }
        "maximize" => {
            let max_v = intern_atom(&conn, "_NET_WM_STATE_MAXIMIZED_VERT")?;
            let max_h = intern_atom(&conn, "_NET_WM_STATE_MAXIMIZED_HORZ")?;
            x11_send_ewmh_client_msg(&conn, root, wid, "_NET_WM_STATE", [1, max_v, max_h, 1, 0])
        }
        "restore" => {
            let max_v = intern_atom(&conn, "_NET_WM_STATE_MAXIMIZED_VERT")?;
            let max_h = intern_atom(&conn, "_NET_WM_STATE_MAXIMIZED_HORZ")?;
            x11_send_ewmh_client_msg(&conn, root, wid, "_NET_WM_STATE", [0, max_v, max_h, 1, 0])?;
            let _ = x11_send_ewmh_client_msg(
                &conn,
                root,
                wid,
                "_NET_ACTIVE_WINDOW",
                [1, x11rb::CURRENT_TIME, 0, 0, 0],
            );
            Ok(())
        }
        "close" => x11_send_ewmh_client_msg(
            &conn,
            root,
            wid,
            "_NET_CLOSE_WINDOW",
            [x11rb::CURRENT_TIME, 1, 0, 0, 0],
        ),
        _ => Err(DesktopError::not_supported(format!(
            "X11 EWMH does not handle `{action}`"
        ))),
    }
}

pub fn manage_window(
    params: &crate::backend::ManageWindowParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let win = resolve_live_window(params.window_id, &params.app)?;
    if params.action == "close" && cfg.safety_mode.is_active() && !params.confirm {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Confirmation required (retry with `confirm: true`): closing a window.",
        ));
    }
    if matches!(
        params.action.as_str(),
        "snap_left" | "snap_right" | "center"
    ) {
        let layout = list_displays()?;
        let disp = win
            .display_id
            .as_deref()
            .and_then(|did| layout.displays.iter().find(|d| d.id == did))
            .or_else(|| layout.displays.iter().find(|d| d.is_primary))
            .or_else(|| layout.displays.first())
            .ok_or_else(|| DesktopError::state_unavailable("No displays found"))?;
        let wa = disp.work_area;
        let (x, y, w, h) = match params.action.as_str() {
            "snap_left" => (
                wa.x.round() as i32,
                wa.y.round() as i32,
                (wa.width / 2.0).round() as i32,
                wa.height.round() as i32,
            ),
            "snap_right" => (
                (wa.x + wa.width / 2.0).round() as i32,
                wa.y.round() as i32,
                (wa.width / 2.0).round() as i32,
                wa.height.round() as i32,
            ),
            _ => (
                (wa.x + (wa.width - win.bounds.width) / 2.0).round() as i32,
                (wa.y + (wa.height - win.bounds.height) / 2.0).round() as i32,
                win.bounds.width.round() as i32,
                win.bounds.height.round() as i32,
            ),
        };
        return move_window(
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
        );
    }

    if !matches!(
        params.action.as_str(),
        "minimize" | "maximize" | "restore" | "close"
    ) {
        return Err(DesktopError::invalid_args(format!(
            "Unsupported manage_window action `{}`",
            params.action
        )));
    }

    let mut via_label: String = format!("manage_window:{}", params.action);
    let mut handled = false;
    if is_wayland_session() {
        if let Some(via) = wayland_manage_window(&win, params.action.as_str()) {
            via_label = format!("{via}:{}", params.action);
            handled = true;
        }
    }
    if !handled && has_x11() && x11_manage_window(&win, params.action.as_str()).is_ok() {
        via_label = format!("x11_ewmh:{}", params.action);
        handled = true;
    }
    if !handled {
        let wid_arg = format!("0x{:x}", win.window_id);
        match params.action.as_str() {
            "minimize" => run_cli_tool("xdotool", &["windowminimize", &wid_arg])?,
            "maximize" => run_cli_tool(
                "wmctrl",
                &[
                    "-i",
                    "-r",
                    &wid_arg,
                    "-b",
                    "add,maximized_vert,maximized_horz",
                ],
            )?,
            "restore" => run_cli_tool(
                "wmctrl",
                &[
                    "-i",
                    "-r",
                    &wid_arg,
                    "-b",
                    "remove,maximized_vert,maximized_horz",
                ],
            )?,
            "close" => run_cli_tool("wmctrl", &["-i", "-c", &wid_arg])?,
            _ => {}
        }
    }
    if params.action == "close" {
        session.remove_window(win.window_id);
        remove_atspi_window(win.window_id);
    }
    // Brief post-action verification so callers know whether the WM applied the state transition.
    std::thread::sleep(Duration::from_millis(60));
    let verified = match params.action.as_str() {
        "close" => resolve_live_window(Some(win.window_id), &params.app).is_err(),
        "minimize" => resolve_live_window(Some(win.window_id), &params.app)
            .map(|w| w.is_minimized)
            .unwrap_or(false),
        "maximize" => resolve_live_window(Some(win.window_id), &params.app)
            .map(|w| w.is_maximized)
            .unwrap_or(false),
        "restore" => resolve_live_window(Some(win.window_id), &params.app)
            .map(|w| !w.is_minimized && !w.is_maximized)
            .unwrap_or(false),
        _ => false,
    };
    let (delivery, message) = if verified {
        (
            DeliveryStatus::DeliveredVerified,
            format!(
                "Applied and verified Linux window action `{}` on [{}].",
                params.action, win.window_id
            ),
        )
    } else {
        (
            DeliveryStatus::DeliveredUnverified,
            format!(
                "Requested Linux window action `{}` on [{}] (window manager state change not yet confirmed).",
                params.action, win.window_id
            ),
        )
    };
    Ok(ActionReceipt {
        delivery,
        via: via_label,
        message,
        window_id: win.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn clipboard_op(
    params: &crate::backend::ClipboardParams,
    cfg: &DesktopConfig,
) -> Result<String, DesktopError> {
    let wayland = has_wayland();
    let x11 = has_x11();
    match params.action.as_str() {
        "read" => {
            let candidates: &[(&str, &[&str])] = if wayland {
                &[
                    ("wl-paste", &["--no-newline"]),
                    ("xclip", &["-o", "-selection", "clipboard"]),
                    ("xsel", &["--clipboard", "--output"]),
                ]
            } else {
                &[
                    ("xclip", &["-o", "-selection", "clipboard"]),
                    ("xsel", &["--clipboard", "--output"]),
                    ("wl-paste", &["--no-newline"]),
                ]
            };
            let mut tried = Vec::new();
            for (cmd, args) in candidates {
                match Command::new(cmd).args(*args).output() {
                    Ok(out) => {
                        if out.status.success() {
                            let text = String::from_utf8_lossy(&out.stdout).into_owned();
                            return if cfg.safety_mode.is_active() {
                                Ok(crate::model::redact_secrets_in_text(&text).into_owned())
                            } else {
                                Ok(text)
                            };
                        }
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        let stderr_low = stderr.to_ascii_lowercase();
                        if stderr_low.contains("nothing is copied")
                            || stderr_low.contains("target string not available")
                            || stderr_low.contains("owner")
                            || (stderr.trim().is_empty() && out.stdout.is_empty())
                        {
                            return Ok(String::new());
                        }
                        return Err(DesktopError::action_failed(format!(
                            "Clipboard read via `{cmd}` failed: {}",
                            stderr.trim()
                        )));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        tried.push(*cmd);
                    }
                    Err(e) => {
                        return Err(DesktopError::action_failed(format!(
                            "Clipboard read via `{cmd}` failed: {e}"
                        )));
                    }
                }
            }
            Err(DesktopError::not_supported(
                crate::backend::common::linux_clipboard_missing_message(wayland, x11, &tried),
            ))
        }
        "write" | "clear" => {
            let text = if params.action == "clear" {
                ""
            } else {
                params.text.as_deref().unwrap_or("")
            };
            let candidates: &[(&str, &[&str])] = if wayland {
                &[
                    ("wl-copy", &[]),
                    ("xclip", &["-i", "-selection", "clipboard"]),
                    ("xsel", &["--clipboard", "--input"]),
                ]
            } else {
                &[
                    ("xclip", &["-i", "-selection", "clipboard"]),
                    ("xsel", &["--clipboard", "--input"]),
                    ("wl-copy", &[]),
                ]
            };
            let mut tried = Vec::new();
            for (cmd, args) in candidates {
                match Command::new(cmd)
                    .args(*args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    Ok(mut child) => {
                        if let Some(mut stdin) = child.stdin.take() {
                            if let Err(e) = stdin.write_all(text.as_bytes()) {
                                return Err(DesktopError::action_failed(format!(
                                    "Clipboard write via `{cmd}` failed: {e}"
                                )));
                            }
                        }
                        let status = child.wait().map_err(|e| {
                            DesktopError::action_failed(format!(
                                "Clipboard write via `{cmd}` wait failed: {e}"
                            ))
                        })?;
                        if !status.success() {
                            return Err(DesktopError::action_failed(format!(
                                "Clipboard write via `{cmd}` exited with status {status}"
                            )));
                        }
                        return Ok(if params.action == "clear" {
                            "Clipboard cleared.".into()
                        } else {
                            format!("Wrote {} char(s) to clipboard.", text.chars().count())
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        tried.push(*cmd);
                    }
                    Err(e) => {
                        return Err(DesktopError::action_failed(format!(
                            "Clipboard write via `{cmd}` failed: {e}"
                        )));
                    }
                }
            }
            Err(DesktopError::not_supported(
                crate::backend::common::linux_clipboard_missing_message(wayland, x11, &tried),
            ))
        }
        other => Err(DesktopError::invalid_args(format!(
            "Unsupported clipboard action `{other}`"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ElementRecord, Rect};

    #[test]
    fn lookup_cached_linux_element_returns_stale_for_missing_element_id_without_index() {
        let cached = crate::session::CachedAppState {
            app_key: "staleapp".into(),
            app_name: "staleapp".into(),
            pid: 12345,
            window_id: 54321,
            window_bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            image_meta: None,
            elements: std::sync::Arc::new(vec![ElementRecord {
                index: 1,
                element_id: "rt:1.2.3".into(),
                runtime_id: vec![1, 2, 3],
                automation_id: String::new(),
                name: "Input".into(),
                name_digest: crate::model::name_digest("Input"),
                role: "Edit".into(),
                class_name: String::new(),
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
                window_hwnd: 54321,
                bounds: None,
                actions: vec!["value".into()],
            }]),
            tree_hash: 0xabcd,
            ax_valid: true,
            process_start_time: None,
            last_unverified_action_sig: None,
            updated_at: std::time::Instant::now(),
        };
        let err = lookup_cached_linux_element(&cached, None, Some("rt:stale.999")).unwrap_err();
        assert_eq!(err.code, crate::model::ErrorCode::Stale);
    }
}
