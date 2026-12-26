#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::io::BufReader;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use x11rb::connection::Connection as X11Connection;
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

use crate::atspi_core::{walk_atspi_app_ext, AtspiNodeInfo, AtspiSource, ObjRef};
use crate::backend::{
    AnnotateAction, AnnotateParams, CaptureScreenParams, ClickParams, DesktopConfig, DragParams,
    FocusWindowParams, GetStateParams, HoverParams, MoveWindowParams, PressKeyParams, QueryParams,
    QueryResult, ScreenCapture, ScrollParams, SecondaryActionParams, SetValueParams,
    TypeTextParams,
};
use crate::image_enc::{
    capture_rgba_to_encoded_image, capture_to_encoded_image, patch_cell_matches, ImageFormat,
    DEFAULT_MAX_IMAGE_BYTES, MIN_SCREENSHOT_DIM,
};
use crate::keys::{parse_key_spec, to_x11_keysym, to_x11_keysym_code, KeyCode, Modifier};
use crate::model::{
    compute_ax_delta_summary, format_element_line, hash_tree_text, ActionReceipt, AppInfo,
    AppSnapshot, CoordSpace, DeliveryStatus, DesktopError, DisplayInfo, DisplayLayout,
    ElementRecord, ImageMeta, Rect, TextLimit, WindowInfo,
};
use crate::overlay_render::{parse_color_bgra, render_annotations, ResolvedAnnotation};
use crate::safety;
use crate::session::{
    resolve_point_to_screen, CachedAppState, SessionStore, MAX_CACHED_APPS, SNAPSHOT_TTL,
};

type AtspiWindowObjs = HashMap<i64, (Instant, HashMap<String, ObjRef>)>;
static ATSPI_OBJS: OnceLock<Mutex<AtspiWindowObjs>> = OnceLock::new();
static OVERLAY_GEN: AtomicU64 = AtomicU64::new(0);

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

fn check_sensitive_linux(
    pid: u32,
    app_or_class: &str,
    title: &str,
    cfg: &DesktopConfig,
    is_capture: bool,
) -> Result<(), DesktopError> {
    if !cfg.safety_mode.is_active() {
        return Ok(());
    }
    let exe = read_proc_exe(pid);
    if safety::is_sensitive_app_denylist(&exe, title, &cfg.sensitive_app_denylist)
        || safety::is_sensitive_app_denylist(app_or_class, title, &cfg.sensitive_app_denylist)
    {
        let kind = if is_capture { "Capture" } else { "Input" };
        return Err(DesktopError::perm_denied(format!(
            "[SafetyGate] {kind} blocked for sensitive credential/security application."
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

pub fn check_window_alive(app: &str, window_id: i64) -> Result<(), DesktopError> {
    ensure_display_session()?;
    let _ = resolve_live_window(Some(window_id), app)?;
    Ok(())
}

fn ensure_display_session() -> Result<(), DesktopError> {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Err(DesktopError::state_unavailable(
            "No graphical desktop session detected (DISPLAY and WAYLAND_DISPLAY are unset).",
        ));
    }
    Ok(())
}

fn has_x11() -> bool {
    std::env::var_os("DISPLAY").is_some()
}

fn has_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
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

pub fn list_displays() -> Result<DisplayLayout, DesktopError> {
    ensure_display_session()?;
    let mut displays = Vec::new();

    if has_x11() {
        if let Ok((conn, screen_num)) = x11_connect() {
            let root = conn.setup().roots[screen_num].root;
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
                                                displays.push(DisplayInfo {
                                                    id: format!("display-{}", displays.len() + 1),
                                                    name,
                                                    index: displays.len() + 1,
                                                    is_primary: out == primary_out,
                                                    bounds: rect,
                                                    work_area: rect,
                                                    dpi_x: 96,
                                                    dpi_y: 96,
                                                    scale_factor: 1.0,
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
                displays.push(DisplayInfo {
                    id: "display-1".into(),
                    name: "X11-root".into(),
                    index: 1,
                    is_primary: true,
                    bounds: rect,
                    work_area: rect,
                    dpi_x: 96,
                    dpi_y: 96,
                    scale_factor: 1.0,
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
        .ok_or_else(|| DesktopError::invalid_args(format!("Display `{query}` not found")))
}

fn assign_display(bounds: Rect, layout: &DisplayLayout) -> Option<String> {
    let (cx, cy) = bounds.center();
    layout
        .displays
        .iter()
        .find(|d| {
            cx >= d.bounds.x
                && cx < d.bounds.x + d.bounds.width
                && cy >= d.bounds.y
                && cy < d.bounds.y + d.bounds.height
        })
        .or_else(|| layout.displays.first())
        .map(|d| d.id.clone())
}

fn x11_list_windows() -> Result<Vec<WindowInfo>, DesktopError> {
    let (conn, screen_num) = x11_connect()?;
    let root = conn.setup().roots[screen_num].root;
    let layout = list_displays()?;

    let atom_client_list = intern_atom(&conn, "_NET_CLIENT_LIST")?;
    let atom_active = intern_atom(&conn, "_NET_ACTIVE_WINDOW")?;
    let atom_pid = intern_atom(&conn, "_NET_WM_PID")?;
    let atom_net_name = intern_atom(&conn, "_NET_WM_NAME")?;
    let atom_utf8 = intern_atom(&conn, "UTF8_STRING")?;

    let mut wins_ids = get_prop_u32_vec(&conn, root, atom_client_list, AtomEnum::WINDOW.into());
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
        let bounds = Rect {
            x: ax,
            y: ay,
            width: geom.width as f64,
            height: geom.height as f64,
        };
        out.push(WindowInfo {
            window_id: wid as i64,
            pid,
            title,
            class_name,
            bounds,
            is_focused: wid == active_id,
            is_minimized: false,
            is_maximized: false,
            is_popup: false,
            display_id: assign_display(bounds, &layout),
            scale_factor: Some(1.0),
        });
    }
    Ok(out)
}

fn parse_wmctrl_windows() -> Result<Vec<WindowInfo>, DesktopError> {
    if has_x11() {
        if let Ok(wins) = x11_list_windows() {
            if !wins.is_empty() {
                return Ok(wins);
            }
        }
    }
    let layout = list_displays()?;
    let out = Command::new("wmctrl")
        .args(["-l", "-p", "-G"])
        .output()
        .map_err(|_| {
            DesktopError::not_supported(
                "No X11 connection or `wmctrl` available for window enumeration on Linux",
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
            display_id: assign_display(bounds, &layout),
            scale_factor: Some(1.0),
        });
    }
    Ok(wins)
}

fn active_window_id() -> Option<i64> {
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
        return wins
            .into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| DesktopError::stale(format!("Window ID {wid} not found")));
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
            "No visible windows matched `{app}` (matches executable name, WM_CLASS, PID, or window title)"
        )));
    }
    matched.sort_by_key(|(rank, w)| std::cmp::Reverse((*rank, w.is_focused as u8)));
    Ok(matched.remove(0).1)
}

struct DbusAtspiSource {
    conn: DbusConnection,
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
        Ok(Self { conn })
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
        self.call::<_, u32>(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            &(bus,),
        )
        .ok()
    }

    fn info(&mut self, obj: &ObjRef) -> Result<AtspiNodeInfo, String> {
        let (b, p) = (obj.bus.as_str(), obj.path.as_str());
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

        let extents = if interfaces.iter().any(|i| i.ends_with("Component")) {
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
) -> Result<(String, ImageMeta), DesktopError> {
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
            return capture_to_encoded_image(canvas, cw, ch, max_edge, format, max_bytes, region)
                .map_err(|e| DesktopError::invalid_args(e.to_string()));
        }

        if private_window_only {
            if let Some(xid) = window_xid {
                let w = bounds.width.round().max(1.0) as u16;
                let h = bounds.height.round().max(1.0) as u16;
                if let Ok((mut bgra, bw, bh)) = x11_capture_bgra(0, 0, w, h, Some(xid)) {
                    if !mask_rects.is_empty() {
                        crate::image_enc::mask_password_rects(&mut bgra, bw, bh, mask_rects);
                    }
                    return capture_to_encoded_image(
                        bgra, bw, bh, max_edge, format, max_bytes, region,
                    )
                    .map_err(|e| DesktopError::invalid_args(e.to_string()));
                }
            }
        }

        let x = bounds.x.round() as i16;
        let y = bounds.y.round() as i16;
        let w = bounds.width.round().max(1.0) as u16;
        let h = bounds.height.round().max(1.0) as u16;
        if let Ok((mut bgra, bw, bh)) = x11_capture_bgra(x, y, w, h, None) {
            if !mask_rects.is_empty() {
                crate::image_enc::mask_password_rects(&mut bgra, bw, bh, mask_rects);
            }
            return capture_to_encoded_image(bgra, bw, bh, max_edge, format, max_bytes, region)
                .map_err(|e| DesktopError::invalid_args(e.to_string()));
        }
    }

    if has_wayland() {
        let (mut rgba, rw, rh) = wayland_portal_screenshot_rgba()?;
        if !mask_rects.is_empty() {
            crate::image_enc::mask_password_rects(&mut rgba, rw, rh, mask_rects);
        }
        return capture_rgba_to_encoded_image(rgba, rw, rh, max_edge, format, max_bytes, region)
            .map_err(|e| DesktopError::invalid_args(e.to_string()));
    }

    let tmp = std::env::temp_dir().join(format!(
        "waystone_dp_{}.png",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let geom = format!(
        "{}x{}+{}+{}",
        bounds.width.round().max(MIN_SCREENSHOT_DIM as f64) as u32,
        bounds.height.round().max(MIN_SCREENSHOT_DIM as f64) as u32,
        bounds.x.round() as i32,
        bounds.y.round() as i32
    );
    let ok = Command::new("maim")
        .args(["-g", &geom, tmp.to_string_lossy().as_ref()])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err(DesktopError::not_supported(
            "Screen capture requires X11, Wayland Screenshot portal, or `maim`.",
        ));
    }
    struct RemoveOnDrop(std::path::PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _tmp_guard = RemoveOnDrop(tmp.clone());
    let file = std::fs::File::open(&tmp)
        .map_err(|e| DesktopError::state_unavailable(format!("Open temp PNG failed: {e}")))?;
    let decoder = png::Decoder::new(BufReader::new(file));
    let mut reader = decoder
        .read_info()
        .map_err(|e| DesktopError::state_unavailable(format!("PNG decode failed: {e}")))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| DesktopError::state_unavailable("PNG dimensions overflow buffer size"))?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| DesktopError::state_unavailable(format!("PNG frame failed: {e}")))?;
    let mut rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width as usize).saturating_mul(info.height as usize).saturating_mul(4));
            for c in buf[..info.buffer_size()].as_chunks::<3>().0 {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        other => {
            return Err(DesktopError::state_unavailable(format!(
                "Unsupported maim PNG color type: {other:?}"
            )));
        }
    };
    if !mask_rects.is_empty() {
        crate::image_enc::mask_password_rects(&mut rgba, info.width, info.height, mask_rects);
    }
    capture_rgba_to_encoded_image(
        rgba,
        info.width,
        info.height,
        max_edge,
        format,
        max_bytes,
        region,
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
            bounds: Some(w.bounds),
        });
        entry.window_count += 1;
        if w.is_focused {
            entry.is_foreground = true;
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
            "No visible windows matched `{app}`"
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
    let mut notes = Vec::new();

    if params.include_ax {
        match DbusAtspiSource::connect() {
            Ok(mut src) => {
                match walk_atspi_app_ext(
                    &mut src,
                    win.pid,
                    start_time,
                    &read_proc_start_time,
                    win.window_id,
                    win.bounds,
                    params.max_tree_depth,
                    params.max_tree_nodes,
                    params.text_limit,
                    params.interactive_only,
                ) {
                    Ok(walked) => {
                        store_atspi_objs(win.window_id, walked.obj_by_element_id);
                        elements = walked.elements;
                        lines = walked.lines;
                        visited_nodes = walked.visited;
                        truncated_by_nodes = walked.truncated_by_nodes;
                        truncated_by_depth = walked.truncated_by_depth;
                        ax_included = true;
                    }
                    Err(e) => notes.push(format!("AT-SPI2 tree unavailable: {e}")),
                }
            }
            Err(e) => notes.push(format!("AT-SPI2 bus unavailable: {e}")),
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

    let mut ocr_added = false;
    if params.include_ocr && has_x11() {
        let x = win.bounds.x.round() as i16;
        let y = win.bounds.y.round() as i16;
        let w = win.bounds.width.round().max(1.0) as u16;
        let h = win.bounds.height.round().max(1.0) as u16;
        let cap = if params.private_window_only {
            x11_capture_bgra(0, 0, w, h, Some(win.window_id as u32))
        } else {
            x11_capture_bgra(x, y, w, h, None)
        };
        if let Ok((mut bgra, bw, bh)) = cap {
            if !password_masks.is_empty() {
                crate::image_enc::mask_password_rects(&mut bgra, bw, bh, &password_masks);
            }
            crate::image_enc::bgra_to_rgba_in_place(&mut bgra);
            let ocr_recs = crate::ocr::recognize_text_from_rgba(
                &bgra,
                bw,
                bh,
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
    }

    let (image_meta, screenshot_base64) = if params.include_screenshot {
        match capture_region_encoded(
            win.bounds,
            Some(win.window_id as u32),
            params.private_window_only,
            None,
            params.max_image_edge,
            params.image_format,
            params.max_image_bytes,
            params.region,
            &password_masks,
        ) {
            Ok((b64, meta)) => (Some(meta), Some(b64)),
            Err(e) => {
                notes.push(e.message);
                (None, None)
            }
        }
    } else {
        let prev_meta = prev_cached
            .as_ref()
            .and_then(|c| c.image_meta.as_deref().cloned());
        (prev_meta, None)
    };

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

    if unchanged {
        return Ok(AppSnapshot {
            app_name: win.title.clone(),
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
        });
    }

    Ok(AppSnapshot {
        app_name: win.title.clone(),
        pid: win.pid,
        window: win,
        focused_summary: None,
        selected_text: None,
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
        cursor_pos: None,
        cursor_shape: None,
        caret_rect: None,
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
            max_tree_depth: 48,
            max_image_edge: 1280,
            image_format: ImageFormat::Jpeg,
            max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
            region: None,
            since_tree_hash: None,
            since_image_hash: None,
            only_if_changed: false,
            private_window_only: false,
            interactive_only: false,
            include_ocr: false,
            diff_crop: false,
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

fn x11_keysym_to_keycode(conn: &RustConnection, keysym: u32) -> Option<u8> {
    let min_kc = conn.setup().min_keycode;
    let max_kc = conn.setup().max_keycode;
    let count = ((max_kc as u16).saturating_sub(min_kc as u16) + 1).min(u8::MAX as u16) as u8;
    let map = conn.get_keyboard_mapping(min_kc, count).ok()?.reply().ok()?;
    let per = map.keysyms_per_keycode as usize;
    if per == 0 {
        return None;
    }
    for (idx, chunk) in map.keysyms.chunks_exact(per).enumerate() {
        if chunk.contains(&keysym) {
            return u8::try_from(min_kc as usize + idx).ok();
        }
    }
    None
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

    let (sx, sy, wid, pid) = if params.element_index.is_some() || params.element_id.is_some() {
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
                if let Ok(mut src) = DbusAtspiSource::connect() {
                    if src.do_action(&obj, &["click", "press", "activate", "toggle", "jump", "open"]).is_ok() {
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
        let do_patch = params.verify_patch.unwrap_or(cfg.verify_visual_patch);
        if do_patch {
            if let Some(im) = img_meta {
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
                    }
                }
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
                message: format!("Clicked ({sx:.0}, {sy:.0}) via X11 XTest."),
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
    )?;
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Clicked ({sx:.0}, {sy:.0}) via xdotool."),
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
    let (sx, sy, wid) = if params.element_index.is_some() || params.element_id.is_some() {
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
                message: format!("Hovered pointer at ({sx:.0}, {sy:.0}) via X11 XTest."),
                window_id: wid,
                pre_action_tree_hash: None,
                allow_hash_verification: false,
                settle_after_action: false,
            });
        }
    }

    let x_s = format!("{}", sx.round() as i32);
    let y_s = format!("{}", sy.round() as i32);
    run_cli_tool("xdotool", &["mousemove", "--sync", &x_s, &y_s])?;
    if params.dwell_ms > 0 {
        std::thread::sleep(Duration::from_millis(params.dwell_ms.min(5000)));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Hovered pointer at ({sx:.0}, {sy:.0})."),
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
    let mut src = DbusAtspiSource::connect().map_err(DesktopError::state_unavailable)?;
    let act = params.action.trim().to_ascii_lowercase();
    match act.as_str() {
        "focus" => src.grab_focus(&obj).map_err(DesktopError::action_failed)?,
        "invoke" | "press" | "default_action" | "toggle" => src
            .do_action(&obj, &["click", "press", "activate", "toggle", "jump", "open"])
            .map_err(DesktopError::uncertain)?,
        "expand" | "collapse" => src
            .do_action(&obj, &["expand or contract", "toggle", "activate", "click"])
            .map_err(DesktopError::uncertain)?,
        "select" => src
            .do_action(&obj, &["select", "click", "activate"])
            .map_err(DesktopError::uncertain)?,
        other => {
            src.do_action(&obj, &[other])
                .map_err(DesktopError::uncertain)?;
        }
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
    )?;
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
    let img_meta = session
        .get_by_window_id(win.window_id)
        .and_then(|c| c.image_meta);
    let (fx, fy) = resolve_point_to_screen(
        params.from_x,
        params.from_y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        win.bounds,
        img_meta.as_deref(),
    )?;
    let (tx, ty) = resolve_point_to_screen(
        params.to_x,
        params.to_y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        win.bounds,
        img_meta.as_deref(),
    )?;
    let btn: u8 = match params.mouse_button.to_ascii_lowercase().as_str() {
        "right" => 3,
        "middle" => 2,
        _ => 1,
    };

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
        "Drag requires an active X11 session on Linux",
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
    }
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
                    if let Ok(mut src) = DbusAtspiSource::connect() {
                        let _ = src.grab_focus(&obj);
                    }
                }
            }
        }
    }
    if has_wayland() && !has_x11() {
        let status = Command::new("wtype")
            .args(["--", &params.text])
            .status()
            .map_err(|_| DesktopError::not_supported("`wtype` is required for Wayland type_text"))?;
        if !status.success() {
            return Err(DesktopError::action_failed("`wtype` exited with non-zero status"));
        }
    } else {
        let status = Command::new("xdotool")
            .args(["type", "--delay", "2", "--", &params.text])
            .status()
            .map_err(|_| DesktopError::not_supported("`xdotool` is required for type_text on Linux"))?;
        if !status.success() {
            return Err(DesktopError::action_failed("`xdotool` type exited with non-zero status"));
        }
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Typed {} char(s) on Linux.", params.text.chars().count()),
        window_id: win.window_id,
        pre_action_tree_hash: None,
        allow_hash_verification: false,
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

    if has_x11() {
        if let Ok((conn, _)) = x11_connect() {
            if let Some(kc) = x11_keysym_to_keycode(&conn, keysym) {
                let mods_guard = X11ModifiersGuard::press(&conn, &parsed.modifiers)?;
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

    let _ = KeyCode::Enter;
    let xdo_key = to_x11_keysym(&parsed).unwrap_or_else(|| params.key.clone());
    run_cli_tool("xdotool", &["key", &xdo_key])?;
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
    let mut src = DbusAtspiSource::connect().map_err(DesktopError::state_unavailable)?;
    src.set_text(&obj, &params.value).map_err(|_| {
        DesktopError::not_supported(format!(
            "Element [{}] ({}, \"{}\") does not support AT-SPI EditableText or Value. Use `query_elements` with `role: \"entry\"`, `\"text\"`, or `\"spin button\"` to find an editable input node, or click the element and use `type_text` instead.",
            rec.index, rec.role, rec.name
        ))
    })?;
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "atspi_value".into(),
        message: format!("Set value on [{}] {} via AT-SPI2.", rec.index, rec.role),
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
    ensure_display_session()?;
    let win = resolve_live_window(params.window_id, &params.app)?;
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

pub fn capture_screen(params: &CaptureScreenParams) -> Result<ScreenCapture, DesktopError> {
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

    let (screenshot_base64, image_meta) = capture_region_encoded(
        bounds,
        None,
        false,
        params.private_app.as_deref(),
        params.max_image_edge,
        params.image_format,
        params.max_image_bytes,
        params.region,
        &[],
    )?;

    let unchanged = params.only_if_changed
        && !image_meta.image_hash.is_empty()
        && params.since_image_hash.as_deref() == Some(image_meta.image_hash.as_str());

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
    ensure_display_session()?;
    let win = resolve_live_window(params.window_id, &params.app)?;
    let wid_arg = format!("0x{:x}", win.window_id);
    match params.action.as_str() {
        "minimize" => {
            run_cli_tool("xdotool", &["windowminimize", &wid_arg])?;
        }
        "maximize" => {
            run_cli_tool(
                "wmctrl",
                &["-i", "-r", &wid_arg, "-b", "add,maximized_vert,maximized_horz"],
            )?;
        }
        "restore" => {
            run_cli_tool(
                "wmctrl",
                &["-i", "-r", &wid_arg, "-b", "remove,maximized_vert,maximized_horz"],
            )?;
        }
        "close" => {
            run_cli_tool("wmctrl", &["-i", "-c", &wid_arg])?;
        }
        "snap_left" | "snap_right" | "center" => {
            let layout = list_displays()?;
            let disp = layout
                .displays
                .iter()
                .find(|d| d.is_primary)
                .or_else(|| layout.displays.first())
                .ok_or_else(|| DesktopError::state_unavailable("No displays found"))?;
            let wa = disp.work_area;
            let (x, y, w, h) = match params.action.as_str() {
                "snap_left" => (wa.x as i32, wa.y as i32, (wa.width / 2.0) as i32, wa.height as i32),
                "snap_right" => ((wa.x + wa.width / 2.0) as i32, wa.y as i32, (wa.width / 2.0) as i32, wa.height as i32),
                _ => (
                    (wa.x + (wa.width - win.bounds.width) / 2.0) as i32,
                    (wa.y + (wa.height - win.bounds.height) / 2.0) as i32,
                    win.bounds.width as i32,
                    win.bounds.height as i32,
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
        other => {
            return Err(DesktopError::invalid_args(format!(
                "Unsupported manage_window action `{other}`"
            )));
        }
    }
    if params.action == "close" {
        session.remove_window(win.window_id);
        remove_atspi_window(win.window_id);
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: format!("manage_window:{}", params.action),
        message: format!("Requested Linux window action `{}` on [{}].", params.action, win.window_id),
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
            use std::io::Write;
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
