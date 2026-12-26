use super::*;
pub(super) static OVERLAY_GEN: AtomicU64 = AtomicU64::new(0);
pub fn clear_overlays() {
    OVERLAY_GEN.fetch_add(1, Ordering::SeqCst);
}

pub(super) fn virtual_screen_rect() -> Rect {
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN) as f64,
            y: GetSystemMetrics(SM_YVIRTUALSCREEN) as f64,
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as f64,
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as f64,
        }
    }
}

pub fn annotate_screen(
    params: &AnnotateParams,
    session: &SessionStore,
) -> Result<String, DesktopError> {
    ensure_per_monitor_dpi_aware();
    if params.action == AnnotateAction::Clear {
        clear_overlays();
        return Ok("Cleared on-screen annotations.".into());
    }
    if params.items.is_empty() {
        return Err(DesktopError::invalid_args(
            "`items` must not be empty when action is `draw`",
        ));
    }

    let vscreen = virtual_screen_rect();
    let mut resolved = Vec::with_capacity(params.items.len());
    let mut primary_wid = 0i64;

    for item in &params.items {
        let mut rect_opt = None;
        let (bounds, img_meta, wid) = if item.app.is_some() || item.window_id.is_some() {
            if item.element_index.is_some() || item.element_id.is_some() {
                let (cached, rec) = require_cached_element(
                    session,
                    item.app.as_deref().unwrap_or(""),
                    item.window_id,
                    item.element_index,
                    item.element_id.as_deref(),
                )?;
                rect_opt = rec.bounds;
                (cached.window_bounds, cached.image_meta.clone(), cached.window_id)
            } else if let Some(ref app) = item.app {
                let win = resolve_target_window(app, item.window_id)?;
                let (b, im) = resolve_fresh_coord_context(&win, item.coord_space, session)?;
                (b, im, hwnd_to_i64(win.hwnd))
            } else if let Some(wid) = item.window_id {
                if let Some(cached) = session.get_by_window_id(wid) {
                    (cached.window_bounds, cached.image_meta.clone(), wid)
                } else {
                    (vscreen, None, wid)
                }
            } else {
                (vscreen, None, 0)
            }
        } else {
            (vscreen, None, 0)
        };
        if primary_wid == 0 && wid != 0 {
            primary_wid = wid;
        }

        let rect = if let Some(r) = rect_opt {
            r
        } else {
            let x = item.x.ok_or_else(|| {
                DesktopError::invalid_args("Annotation item requires (`x`, `y`) or (`app`/`window_id` + `element_index`/`element_id`)")
            })?;
            let y = item.y.ok_or_else(|| {
                DesktopError::invalid_args("Annotation item requires (`x`, `y`) or (`app`/`window_id` + `element_index`/`element_id`)")
            })?;
            let (sx, sy) = resolve_point_to_screen(
                x,
                y,
                item.coord_space,
                item.screenshot_id.as_deref(),
                bounds,
                img_meta.as_deref(),
            )?;
            let (sw, sh) = match item.coord_space {
                crate::model::CoordSpace::Normalized => (
                    item.width.map(|w| w * bounds.width / 1000.0).unwrap_or(48.0),
                    item.height.map(|h| h * bounds.height / 1000.0).unwrap_or(48.0),
                ),
                crate::model::CoordSpace::Screenshot => {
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
            color: crate::overlay_render::parse_color_bgra(item.color.as_deref()),
        });
    }

    let Some((ox, oy, canvas)) = crate::overlay_render::render_annotations(&resolved) else {
        return Err(DesktopError::invalid_args("No drawable annotations"));
    };

    let my_gen = OVERLAY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let duration_ms = params.duration_ms.clamp(250, 30_000);

    std::thread::Builder::new()
        .name("waystone-desktop-overlay".into())
        .spawn(move || unsafe {
            let class_w: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title_w: Vec<u16> = "Waystone Guide Overlay\0".encode_utf16().collect();
            let hinst = GetModuleHandleW(None)
                .ok()
                .map(|h| windows::Win32::Foundation::HINSTANCE(h.0))
                .unwrap_or_default();
            let ex_style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE;
            let Ok(hwnd) = CreateWindowExW(
                ex_style,
                windows::core::PCWSTR(class_w.as_ptr()),
                windows::core::PCWSTR(title_w.as_ptr()),
                WS_POPUP,
                ox,
                oy,
                canvas.width as i32,
                canvas.height as i32,
                None,
                None,
                hinst,
                None,
            ) else {
                return;
            };
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);

            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: canvas.width as i32,
                    biHeight: -(canvas.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            if let Ok(hbmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
                if !bits.is_null() {
                    std::ptr::copy_nonoverlapping(
                        canvas.bgra.as_ptr(),
                        bits as *mut u8,
                        canvas.bgra.len(),
                    );
                    let _sel_guard = SelectedObjGuard::select(mem_dc, HGDIOBJ(hbmp.0));
                    let pt_dst = POINT { x: ox, y: oy };
                    let sz = SIZE {
                        cx: canvas.width as i32,
                        cy: canvas.height as i32,
                    };
                    let pt_src = POINT { x: 0, y: 0 };
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    let _ = UpdateLayeredWindow(
                        hwnd,
                        screen_dc,
                        Some(&pt_dst),
                        Some(&sz),
                        mem_dc,
                        Some(&pt_src),
                        windows::Win32::Foundation::COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    );
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            let deadline = Instant::now() + Duration::from_millis(duration_ms);
            let mut msg = MSG::default();
            while Instant::now() < deadline && OVERLAY_GEN.load(Ordering::SeqCst) == my_gen {
                while PeekMessageW(&mut msg, hwnd, 0, 0, PM_NOREMOVE).as_bool() {
                    if !PeekMessageW(&mut msg, hwnd, 0, 0, windows::Win32::UI::WindowsAndMessaging::PM_REMOVE).as_bool() {
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            let _ = DestroyWindow(hwnd);
        })
        .map_err(|e| DesktopError::action_failed(format!("Failed to spawn overlay thread: {e}")))?;

    let _ = primary_wid;
    Ok(format!(
        "Rendered {} annotation(s) on-screen for {}ms.",
        resolved.len(),
        duration_ms
    ))
}

