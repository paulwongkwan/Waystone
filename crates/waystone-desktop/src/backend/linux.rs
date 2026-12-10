use std::process::Command;
use std::time::Instant;

use crate::backend::{
    ClickParams, DesktopConfig, DragParams, FocusWindowParams, GetStateParams, PressKeyParams,
    QueryParams, QueryResult, ScrollParams, SecondaryActionParams, SetValueParams, TypeTextParams,
};
use crate::model::{
    ActionReceipt, AppInfo, AppSnapshot, DeliveryStatus, DesktopError, DisplayInfo, DisplayLayout,
    Rect, WindowInfo,
};
use crate::session::{resolve_point_to_screen, CachedAppState, SessionStore};

fn ensure_display_session() -> Result<(), DesktopError> {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Err(DesktopError::state_unavailable(
            "No graphical desktop session detected (DISPLAY and WAYLAND_DISPLAY are unset).",
        ));
    }
    Ok(())
}

pub fn list_displays() -> Result<DisplayLayout, DesktopError> {
    ensure_display_session()?;
    let mut displays = Vec::new();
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
                                let bounds = Rect {
                                    x,
                                    y,
                                    width: w,
                                    height: h,
                                };
                                displays.push(DisplayInfo {
                                    id: String::new(),
                                    name: name.clone(),
                                    index: 0,
                                    is_primary,
                                    bounds,
                                    work_area: bounds,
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
    if displays.is_empty() {
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        };
        displays.push(DisplayInfo {
            id: "display-1".into(),
            name: "default".into(),
            index: 1,
            is_primary: true,
            bounds,
            work_area: bounds,
            dpi_x: 96,
            dpi_y: 96,
            scale_factor: 1.0,
        });
    } else {
        displays.sort_by(|a, b| {
            b.is_primary
                .cmp(&a.is_primary)
                .then_with(|| a.bounds.x.partial_cmp(&b.bounds.x).unwrap_or(std::cmp::Ordering::Equal))
        });
        for (i, d) in displays.iter_mut().enumerate() {
            d.index = i + 1;
            d.id = format!("display-{}", i + 1);
        }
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

fn parse_wmctrl_windows() -> Result<Vec<WindowInfo>, DesktopError> {
    ensure_display_session()?;
    let out = Command::new("wmctrl").args(["-l", "-p", "-G"]).output();
    let Ok(output) = out else {
        return Err(DesktopError::not_supported(
            "Linux window enumeration requires `wmctrl` (or `xdotool`) on PATH.",
        ));
    };
    if !output.status.success() {
        return Err(DesktopError::state_unavailable("`wmctrl -l -p -G` failed"));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut wins = Vec::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 8 {
            continue;
        }
        let wid_hex = parts[0].trim_start_matches("0x");
        let wid = i64::from_str_radix(wid_hex, 16).unwrap_or(0);
        let pid = parts[2].parse::<u32>().unwrap_or(0);
        let x = parts[3].parse::<f64>().unwrap_or(0.0);
        let y = parts[4].parse::<f64>().unwrap_or(0.0);
        let width = parts[5].parse::<f64>().unwrap_or(0.0);
        let height = parts[6].parse::<f64>().unwrap_or(0.0);
        let title = parts[8..].join(" ");
        wins.push(WindowInfo {
            window_id: wid,
            pid,
            title,
            class_name: String::new(),
            bounds: Rect {
                x,
                y,
                width,
                height,
            },
            is_focused: false,
            is_minimized: false,
            is_maximized: false,
            is_popup: false,
            display_id: None,
            scale_factor: None,
        });
    }
    if let Ok(layout) = list_displays() {
        for w in &mut wins {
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
    Ok(wins)
}

pub fn list_apps() -> Result<Vec<AppInfo>, DesktopError> {
    let wins = parse_wmctrl_windows()?;
    let mut apps = std::collections::BTreeMap::<u32, AppInfo>::new();
    for w in wins {
        let entry = apps.entry(w.pid).or_insert_with(|| AppInfo {
            name: w.title.clone(),
            pid: w.pid,
            executable: String::new(),
            window_count: 0,
            is_foreground: false,
            is_taskbar: false,
            bounds: None,
        });
        entry.window_count += 1;
    }
    Ok(apps.into_values().collect())
}

pub fn list_windows(app: &str, display: Option<&str>) -> Result<Vec<WindowInfo>, DesktopError> {
    let q = app.trim().to_ascii_lowercase();
    let d_q = display.map(str::trim).filter(|s| !s.is_empty());
    let primary_id = if d_q.is_some_and(|d| d.eq_ignore_ascii_case("primary")) {
        list_displays()
            .ok()
            .and_then(|l| l.displays.into_iter().find(|d| d.is_primary).map(|d| d.id))
    } else {
        None
    };
    let wins: Vec<WindowInfo> = parse_wmctrl_windows()?
        .into_iter()
        .filter(|w| w.title.to_ascii_lowercase().contains(&q) || w.pid.to_string() == q)
        .filter(|w| match d_q {
            None => true,
            Some(d) if d.eq_ignore_ascii_case("primary") => w.display_id == primary_id,
            Some(d) => w.display_id.as_deref().is_some_and(|id| {
                id.eq_ignore_ascii_case(d) || id.strip_prefix("display-") == Some(d)
            }),
        })
        .collect();
    if wins.is_empty() {
        return Err(DesktopError::app_not_found(format!(
            "No visible windows matched `{app}`"
        )));
    }
    Ok(wins)
}

pub fn get_app_state(
    params: &GetStateParams,
    session: &SessionStore,
) -> Result<AppSnapshot, DesktopError> {
    let wins = list_windows(&params.app, None)?;
    let win = if let Some(wid) = params.window_id {
        wins.into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| DesktopError::stale(format!("Window ID {wid} not found")))?
    } else {
        wins.into_iter().next().unwrap()
    };

    session.put(CachedAppState {
        app_key: SessionStore::normalize_key(&params.app),
        app_name: win.title.clone(),
        pid: win.pid,
        window_id: win.window_id,
        window_bounds: win.bounds,
        image_meta: None,
        elements: Vec::new(),
        tree_hash: 0,
        ax_valid: false,
        updated_at: Instant::now(),
    });

    Ok(AppSnapshot {
        app_name: win.title.clone(),
        pid: win.pid,
        window: win,
        focused_summary: None,
        selected_text: None,
        tree_text: String::new(),
        elements: Vec::new(),
        image_meta: None,
        screenshot_base64: None,
        ax_included: params.include_ax,
        tree_hash: 0,
        truncated: false,
        truncated_by_nodes: false,
        truncated_by_depth: false,
        visited_nodes: 0,
        note: Some("Linux lightweight adapter provides window geometry and xdotool actions.".into()),
        captured_at: Instant::now(),
    })
}

pub fn query_elements(
    _params: &QueryParams,
    _session: &SessionStore,
) -> Result<QueryResult, DesktopError> {
    ensure_display_session()?;
    Err(DesktopError::not_supported(
        "Accessibility element query requires AT-SPI2; use coordinate actions on Linux.",
    ))
}

pub fn click(
    params: &ClickParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    if params.click_method == "global" && !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "click_method `global` requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }
    let (Some(x), Some(y)) = (params.x, params.y) else {
        return Err(DesktopError::invalid_args(
            "Provide `x` and `y` coordinates on Linux",
        ));
    };
    let cached = session.get(&params.app).ok_or_else(|| {
        DesktopError::stale("Call `get_app_state` first.")
    })?;
    let (sx, sy) = resolve_point_to_screen(
        x,
        y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        cached.window_bounds,
        cached.image_meta.as_ref(),
    )?;
    let btn = match params.mouse_button.as_str() {
        "right" => "3",
        "middle" => "2",
        _ => "1",
    };
    let status = Command::new("xdotool")
        .args([
            "mousemove",
            &format!("{}", sx.round() as i32),
            &format!("{}", sy.round() as i32),
            "click",
            "--repeat",
            &format!("{}", params.click_count.max(1)),
            btn,
        ])
        .status()
        .map_err(|_| DesktopError::not_supported("`xdotool` is required for Linux input"))?;
    if !status.success() {
        return Err(DesktopError::action_failed("xdotool click failed"));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Clicked ({sx:.0}, {sy:.0}) via xdotool."),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn perform_secondary_action(
    _params: &SecondaryActionParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    Err(DesktopError::not_supported(
        "perform_secondary_action is not supported on the Linux lightweight adapter",
    ))
}

pub fn scroll(
    _params: &ScrollParams,
    _cfg: &DesktopConfig,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    Err(DesktopError::not_supported(
        "scroll requires coordinate/xdotool support on Linux",
    ))
}

pub fn drag(
    _params: &DragParams,
    _cfg: &DesktopConfig,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    Err(DesktopError::not_supported(
        "drag is not supported on the Linux lightweight adapter",
    ))
}

pub fn type_text(
    params: &TypeTextParams,
    _cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let cached = session.get(&params.app).ok_or_else(|| {
        DesktopError::stale("Call `get_app_state` first.")
    })?;
    let status = Command::new("xdotool")
        .args(["type", "--clearmodifiers", &params.text])
        .status()
        .map_err(|_| DesktopError::not_supported("`xdotool` is required for Linux typing"))?;
    if !status.success() {
        return Err(DesktopError::action_failed("xdotool type failed"));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Typed {} char(s) via xdotool.", params.text.chars().count()),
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
    ensure_display_session()?;
    let cached = session.get(&params.app).ok_or_else(|| {
        DesktopError::stale("Call `get_app_state` first.")
    })?;
    let status = Command::new("xdotool")
        .args(["key", &params.key])
        .status()
        .map_err(|_| DesktopError::not_supported("`xdotool` is required for Linux key presses"))?;
    if !status.success() {
        return Err(DesktopError::action_failed("xdotool key failed"));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Pressed `{}` via xdotool.", params.key),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: true,
        settle_after_action: false,
    })
}

pub fn set_value(
    _params: &SetValueParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    Err(DesktopError::not_supported(
        "set_value is not supported on the Linux lightweight adapter",
    ))
}

pub fn focus_window(
    params: &FocusWindowParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    let wins = list_windows(&params.app, None)?;
    let win = if let Some(wid) = params.window_id {
        wins.into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| DesktopError::stale(format!("Window ID {wid} not found")))?
    } else {
        wins.into_iter().next().unwrap()
    };
    let wid_arg = format!("0x{:x}", win.window_id);
    let status = Command::new("wmctrl")
        .args(["-i", "-a", &wid_arg])
        .status()
        .map_err(|_| DesktopError::not_supported("`wmctrl` is required to focus windows on Linux"))?;
    if !status.success() {
        return Err(DesktopError::action_failed("wmctrl focus failed"));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "wmctrl".into(),
        message: format!("Focused `{}` via wmctrl.", win.title),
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
        "capture_screen is not yet implemented on Linux",
    ))
}

pub fn move_window(
    _params: &crate::backend::MoveWindowParams,
    _session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    Err(DesktopError::not_supported(
        "move_window is not yet implemented on Linux",
    ))
}
