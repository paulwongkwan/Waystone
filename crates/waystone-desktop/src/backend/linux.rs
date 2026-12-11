use std::process::Command;
use std::time::{Duration, Instant};

use crate::backend::{
    CaptureScreenParams, ClickParams, DesktopConfig, DragParams, FocusWindowParams, GetStateParams,
    MoveWindowParams, PressKeyParams, QueryParams, QueryResult, ScreenCapture, ScrollParams,
    SecondaryActionParams, SetValueParams, TypeTextParams,
};
use crate::image_enc::{capture_rgba_to_encoded_image, MIN_SCREENSHOT_DIM};
use crate::keys::{parse_key_spec, to_x11_keysym};
use crate::model::{
    ActionReceipt, AppInfo, AppSnapshot, CoordSpace, DeliveryStatus, DesktopError, DisplayInfo,
    DisplayLayout, ImageMeta, Rect, WindowInfo,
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
    let max_x = displays
        .iter()
        .map(|d| d.bounds.x + d.bounds.width)
        .fold(f64::NEG_INFINITY, f64::max);
    let max_y = displays
        .iter()
        .map(|d| d.bounds.y + d.bounds.height)
        .fold(f64::NEG_INFINITY, f64::max);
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

fn resolve_display_id<'a>(
    layout: &'a DisplayLayout,
    query: &str,
) -> Result<&'a DisplayInfo, DesktopError> {
    let q = query.trim();
    layout
        .displays
        .iter()
        .find(|d| {
            if q.eq_ignore_ascii_case("primary") {
                d.is_primary
            } else {
                d.id.eq_ignore_ascii_case(q)
                    || d.id.strip_prefix("display-") == Some(q)
                    || d.name.eq_ignore_ascii_case(q)
            }
        })
        .ok_or_else(|| {
            DesktopError::invalid_args(format!(
                "Unknown display `{query}`. Call `list_displays` to see active displays."
            ))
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
    let active_wid = active_window_id();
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
            is_focused: active_wid == Some(wid),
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

fn active_window_id() -> Option<i64> {
    let out = Command::new("xdotool").arg("getactivewindow").output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse::<i64>().ok()
}

fn resolve_live_window(window_id: Option<i64>, app: &str) -> Result<WindowInfo, DesktopError> {
    if let Some(wid) = window_id {
        let wins = parse_wmctrl_windows()?;
        return wins
            .into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| DesktopError::stale(format!("Window ID {wid} is no longer open")));
    }
    let wins = list_windows(app, None)?;
    Ok(wins.into_iter().next().unwrap())
}

fn resolve_cached_window(
    window_id: Option<i64>,
    app: &str,
    session: &SessionStore,
) -> Result<CachedAppState, DesktopError> {
    if let Some(wid) = window_id {
        if let Some(cached) = session.get_by_window_id(wid) {
            return Ok(cached);
        }
    }
    if !app.trim().is_empty() {
        if let Some(cached) = session.get(app) {
            if window_id.is_none_or(|wid| cached.window_id == wid) {
                return Ok(cached);
            }
        }
    }
    Err(DesktopError::stale("Call `get_app_state` first."))
}

fn validate_screen_point(sx: f64, sy: f64) -> Result<(i32, i32), DesktopError> {
    if !sx.is_finite() || !sy.is_finite() {
        return Err(DesktopError::invalid_args(
            "Coordinates must be finite numbers.",
        ));
    }
    let layout = list_displays()?;
    let vb = layout.virtual_bounds;
    if sx < vb.x || sy < vb.y || sx >= vb.x + vb.width || sy >= vb.y + vb.height {
        return Err(DesktopError::invalid_args(format!(
            "Target coordinate ({sx:.0}, {sy:.0}) is outside virtual desktop bounds ({:.0},{:.0} {}x{}).",
            vb.x, vb.y, vb.width, vb.height
        )));
    }
    Ok((sx.round() as i32, sy.round() as i32))
}

fn ensure_window_active(win: &WindowInfo) -> Result<(), DesktopError> {
    if active_window_id() == Some(win.window_id) {
        return Ok(());
    }
    let wid_hex = format!("0x{:x}", win.window_id);
    let _ = Command::new("wmctrl").args(["-i", "-a", &wid_hex]).output();
    if active_window_id() == Some(win.window_id) {
        return Ok(());
    }
    let wid_dec = win.window_id.to_string();
    let _ = Command::new("xdotool")
        .args(["windowactivate", "--sync", &wid_dec])
        .output();

    for _ in 0..10 {
        if active_window_id() == Some(win.window_id) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    Err(DesktopError::action_failed(format!(
        "Target window `{}` (id {}) could not be focused before keyboard input; refusing to send input to another active window.",
        win.title, win.window_id
    )))
}

fn decode_png_to_rgba(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder
        .read_info()
        .map_err(|e| DesktopError::action_failed(format!("Failed to decode X11 PNG capture: {e}")))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| DesktopError::action_failed(format!("Failed to read X11 PNG frame: {e}")))?;
    let frame = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => frame.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width as usize) * (info.height as usize) * 4);
            for rgb in frame.as_chunks::<3>().0 {
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            out
        }
        other => {
            return Err(DesktopError::action_failed(format!(
                "Unsupported X11 PNG color format: {other:?}"
            )));
        }
    };
    Ok((rgba, info.width, info.height))
}

fn capture_x11_region_rgba(
    x: i32,
    y: i32,
    w: u32,
    h: u32,
) -> Result<(Vec<u8>, u32, u32), DesktopError> {
    ensure_display_session()?;
    if w < MIN_SCREENSHOT_DIM || h < MIN_SCREENSHOT_DIM {
        return Err(DesktopError::invalid_args(format!(
            "Capture region is too small ({w}x{h}); minimum is {MIN_SCREENSHOT_DIM}x{MIN_SCREENSHOT_DIM}."
        )));
    }
    let geom = format!("{w}x{h}+{x}+{y}");
    if let Ok(out) = Command::new("maim")
        .args(["-g", &geom, "--format=png", "/dev/stdout"])
        .output()
    {
        if out.status.success() && !out.stdout.is_empty() {
            return decode_png_to_rgba(&out.stdout);
        }
    }
    if let Ok(out) = Command::new("import")
        .args(["-window", "root", "-crop", &geom, "+repage", "png:-"])
        .output()
    {
        if out.status.success() && !out.stdout.is_empty() {
            return decode_png_to_rgba(&out.stdout);
        }
    }
    let display_env = std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".into());
    let video_size = format!("{w}x{h}");
    let grab_input = format!("{display_env}+{x},{y}");
    if let Ok(out) = Command::new("ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-f",
            "x11grab",
            "-video_size",
            &video_size,
            "-i",
            &grab_input,
            "-vframes",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "-",
        ])
        .output()
    {
        if out.status.success() && !out.stdout.is_empty() {
            return decode_png_to_rgba(&out.stdout);
        }
    }

    Err(DesktopError::not_supported(
        "Linux X11 screenshot capture requires `maim`, `import` (ImageMagick), or `ffmpeg` on PATH.",
    ))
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

    let mut wins: Vec<WindowInfo> = parse_wmctrl_windows()?
        .into_iter()
        .filter(|w| w.title.to_ascii_lowercase().contains(&q) || w.pid.to_string() == q)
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
    session: &SessionStore,
) -> Result<AppSnapshot, DesktopError> {
    let win = resolve_live_window(params.window_id, &params.app)?;

    let (image_meta, screenshot_base64) = if params.include_screenshot {
        let wx = win.bounds.x.round() as i32;
        let wy = win.bounds.y.round() as i32;
        let ww = win.bounds.width.round().max(0.0) as u32;
        let wh = win.bounds.height.round().max(0.0) as u32;
        let (rgba, rw, rh) = capture_x11_region_rgba(wx, wy, ww, wh)?;
        let (b64, meta) = capture_rgba_to_encoded_image(
            rgba,
            rw,
            rh,
            params.max_image_edge,
            params.image_format,
            params.max_image_bytes,
            params.region,
        )
        .map_err(|e| DesktopError::invalid_args(e.to_string()))?;
        (Some(meta), Some(b64))
    } else {
        let prev_meta: Option<ImageMeta> = session
            .get_by_window_id(win.window_id)
            .and_then(|c| c.image_meta);
        (prev_meta, None)
    };

    session.put(CachedAppState {
        app_key: SessionStore::normalize_key(&params.app),
        app_name: win.title.clone(),
        pid: win.pid,
        window_id: win.window_id,
        window_bounds: win.bounds,
        image_meta: image_meta.clone(),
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
        image_meta,
        screenshot_base64,
        ax_included: params.include_ax,
        tree_hash: 0,
        truncated: false,
        truncated_by_nodes: false,
        truncated_by_depth: false,
        visited_nodes: 0,
        note: Some(
            "Linux lightweight adapter provides window geometry, X11 screenshots (when maim/import/ffmpeg is available), and xdotool actions (no AT-SPI2 tree)."
                .into(),
        ),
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
    let btn = match params.mouse_button.as_str() {
        "left" => "1",
        "middle" => "2",
        "right" => "3",
        other => {
            return Err(DesktopError::invalid_args(format!(
                "`mouse_button` must be `left`, `right`, or `middle` (got `{other}`)"
            )));
        }
    };
    let (Some(x), Some(y)) = (params.x, params.y) else {
        return Err(DesktopError::invalid_args(
            "Provide `x` and `y` coordinates on Linux",
        ));
    };
    let mut cached = resolve_cached_window(params.window_id, &params.app, session)?;
    if let Ok(live) = resolve_live_window(Some(cached.window_id), &params.app) {
        cached.window_bounds = live.bounds;
        session.update_window_bounds(cached.window_id, live.bounds);
    }
    let (sx, sy) = resolve_point_to_screen(
        x,
        y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        cached.window_bounds,
        cached.image_meta.as_ref(),
    )?;
    if params.coord_space == CoordSpace::Window
        && (x < 0.0
            || y < 0.0
            || x >= cached.window_bounds.width
            || y >= cached.window_bounds.height)
    {
        return Err(DesktopError::invalid_args(format!(
            "Window-local coordinate ({x:.0}, {y:.0}) is outside window bounds ({}x{}).",
            cached.window_bounds.width, cached.window_bounds.height
        )));
    }
    let (sxi, syi) = validate_screen_point(sx, sy)?;
    let out = Command::new("xdotool")
        .args([
            "mousemove",
            "--",
            &sxi.to_string(),
            &syi.to_string(),
            "click",
            "--repeat",
            &params.click_count.max(1).to_string(),
            btn,
        ])
        .output()
        .map_err(|_| DesktopError::not_supported("`xdotool` is required for Linux input"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(DesktopError::action_failed(format!(
            "xdotool click failed: {}",
            stderr.trim()
        )));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Clicked ({sxi}, {syi}) via xdotool."),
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
    params: &ScrollParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    if !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "scroll on Linux requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }
    let btn = match params.direction.to_ascii_lowercase().as_str() {
        "up" => "4",
        "down" => "5",
        "left" => "6",
        "right" => "7",
        other => {
            return Err(DesktopError::invalid_args(format!(
                "Invalid scroll direction `{other}` (expected up, down, left, or right)"
            )));
        }
    };
    let (Some(x), Some(y)) = (params.x, params.y) else {
        return Err(DesktopError::invalid_args(
            "Provide `x` and `y` coordinates for `scroll` on Linux",
        ));
    };
    let mut cached = resolve_cached_window(params.window_id, &params.app, session)?;
    if let Ok(live) = resolve_live_window(Some(cached.window_id), &params.app) {
        cached.window_bounds = live.bounds;
        session.update_window_bounds(cached.window_id, live.bounds);
    }
    let (sx, sy) = resolve_point_to_screen(
        x,
        y,
        params.coord_space,
        params.screenshot_id.as_deref(),
        cached.window_bounds,
        cached.image_meta.as_ref(),
    )?;
    let (sxi, syi) = validate_screen_point(sx, sy)?;
    let notches = ((params.pages * 3.0).round() as u32).max(1);
    let out = Command::new("xdotool")
        .args([
            "mousemove",
            "--",
            &sxi.to_string(),
            &syi.to_string(),
            "click",
            "--repeat",
            &notches.to_string(),
            btn,
        ])
        .output()
        .map_err(|_| DesktopError::not_supported("`xdotool` is required for Linux scroll"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(DesktopError::action_failed(format!(
            "xdotool scroll failed: {}",
            stderr.trim()
        )));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!(
            "Scrolled `{}` ({notches} notch(es)) at ({sxi}, {syi}) via xdotool.",
            params.direction
        ),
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
    ensure_display_session()?;
    if !cfg.allow_global_input {
        return Err(DesktopError::perm_denied(
            "drag on Linux requires WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT=1",
        ));
    }
    let mut cached = resolve_cached_window(params.window_id, &params.app, session)?;
    if let Ok(live) = resolve_live_window(Some(cached.window_id), &params.app) {
        cached.window_bounds = live.bounds;
        session.update_window_bounds(cached.window_id, live.bounds);
    }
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
    let (fxi, fyi) = validate_screen_point(fx, fy)?;
    let (txi, tyi) = validate_screen_point(tx, ty)?;
    let out = Command::new("xdotool")
        .args([
            "mousemove",
            "--",
            &fxi.to_string(),
            &fyi.to_string(),
            "mousedown",
            "1",
            "mousemove",
            "--sync",
            "--",
            &txi.to_string(),
            &tyi.to_string(),
            "mouseup",
            "1",
        ])
        .output()
        .map_err(|_| DesktopError::not_supported("`xdotool` is required for Linux drag"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(DesktopError::action_failed(format!(
            "xdotool drag failed: {}",
            stderr.trim()
        )));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Dragged from ({fxi}, {fyi}) to ({txi}, {tyi}) via xdotool."),
        window_id: cached.window_id,
        pre_action_tree_hash: Some(cached.tree_hash),
        allow_hash_verification: false,
        settle_after_action: false,
    })
}

pub fn type_text(
    params: &TypeTextParams,
    _cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ActionReceipt, DesktopError> {
    ensure_display_session()?;
    if params.element_index.is_some() || params.element_id.is_some() {
        return Err(DesktopError::not_supported(
            "Element targeting for `type_text` requires AT-SPI2 on Linux; click the input field by coordinates first.",
        ));
    }
    let cached = resolve_cached_window(params.window_id, &params.app, session)?;
    let win = resolve_live_window(Some(cached.window_id), &params.app)?;
    ensure_window_active(&win)?;

    let out = Command::new("xdotool")
        .args(["type", "--clearmodifiers", "--", &params.text])
        .output()
        .map_err(|_| DesktopError::not_supported("`xdotool` is required for Linux typing"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(DesktopError::action_failed(format!(
            "xdotool type failed: {}",
            stderr.trim()
        )));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!(
            "Typed {} char(s) into `{}` via xdotool.",
            params.text.chars().count(),
            win.title
        ),
        window_id: win.window_id,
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
    let parsed = parse_key_spec(&params.key)?;
    let x11_key = to_x11_keysym(&parsed).ok_or_else(|| {
        DesktopError::invalid_args(format!("Unsupported X11 key `{}`", params.key))
    })?;
    let cached = resolve_cached_window(params.window_id, &params.app, session)?;
    let win = resolve_live_window(Some(cached.window_id), &params.app)?;
    ensure_window_active(&win)?;

    let out = Command::new("xdotool")
        .args(["key", "--clearmodifiers", "--", &x11_key])
        .output()
        .map_err(|_| DesktopError::not_supported("`xdotool` is required for Linux key presses"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("No such key name") || stderr.contains("Unknown key") {
        return Err(DesktopError::invalid_args(format!(
            "Unsupported X11 key `{}`: {}",
            params.key,
            stderr.trim()
        )));
    }
    if !out.status.success() {
        return Err(DesktopError::action_failed(format!(
            "xdotool key failed: {}",
            stderr.trim()
        )));
    }
    Ok(ActionReceipt {
        delivery: DeliveryStatus::DeliveredUnverified,
        via: "xdotool".into(),
        message: format!("Pressed `{}` in `{}` via xdotool.", params.key, win.title),
        window_id: win.window_id,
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
    let win = resolve_live_window(params.window_id, &params.app)?;
    let wid_arg = format!("0x{:x}", win.window_id);
    let out = Command::new("wmctrl")
        .args(["-i", "-a", &wid_arg])
        .output()
        .map_err(|_| DesktopError::not_supported("`wmctrl` is required to focus windows on Linux"))?;
    if !out.status.success() {
        return Err(DesktopError::action_failed("wmctrl focus failed"));
    }
    let delivery = if active_window_id() == Some(win.window_id) {
        DeliveryStatus::DeliveredVerified
    } else {
        DeliveryStatus::DeliveredUnverified
    };
    Ok(ActionReceipt {
        delivery,
        via: "wmctrl".into(),
        message: format!("Focused `{}` via wmctrl.", win.title),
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

    let (rgba, rw, rh) = capture_x11_region_rgba(
        bounds.x.round() as i32,
        bounds.y.round() as i32,
        bounds.width.round().max(0.0) as u32,
        bounds.height.round().max(0.0) as u32,
    )?;
    let (screenshot_base64, image_meta) = capture_rgba_to_encoded_image(
        rgba,
        rw,
        rh,
        params.max_image_edge,
        params.image_format,
        params.max_image_bytes,
        params.region,
    )
    .map_err(|e| DesktopError::invalid_args(e.to_string()))?;

    Ok(ScreenCapture {
        display_id,
        bounds,
        scale_factor,
        displays,
        image_meta,
        screenshot_base64,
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
            disp.work_area.x.round() as i32 + params.x,
            disp.work_area.y.round() as i32 + params.y,
        )
    } else {
        (params.x, params.y)
    };
    let wid_arg = format!("0x{:x}", win.window_id);
    let _ = Command::new("wmctrl")
        .args(["-i", "-r", &wid_arg, "-b", "remove,maximized_vert,maximized_horz"])
        .output();
    let tw = params.width.unwrap_or(-1);
    let th = params.height.unwrap_or(-1);
    let spec = format!("0,{tx},{ty},{tw},{th}");
    let out = Command::new("wmctrl")
        .args(["-i", "-r", &wid_arg, "-e", &spec])
        .output()
        .map_err(|_| DesktopError::not_supported("`wmctrl` is required to move windows on Linux"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(DesktopError::action_failed(format!(
            "wmctrl move failed: {}",
            stderr.trim()
        )));
    }
    let updated = resolve_live_window(Some(win.window_id), &params.app).unwrap_or(win);
    session.update_window_bounds(updated.window_id, updated.bounds);
    let pos_ok = (updated.bounds.x - tx as f64).abs() <= 20.0
        && (updated.bounds.y - ty as f64).abs() <= 40.0;
    Ok(ActionReceipt {
        delivery: if pos_ok {
            DeliveryStatus::DeliveredVerified
        } else {
            DeliveryStatus::DeliveredUnverified
        },
        via: "wmctrl".into(),
        message: format!(
            "Moved `{}` to ({:.0}, {:.0}, {:.0}x{:.0}) via wmctrl.",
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
    })
}
