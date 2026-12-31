use super::*;
pub fn capture_screen(
    params: &crate::backend::CaptureScreenParams,
    session: &SessionStore,
) -> Result<crate::backend::ScreenCapture, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let layout = list_displays()?;
    let target_display = params
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (display_id, bounds, scale_factor) = match target_display {
        None => ("all".to_string(), layout.virtual_bounds, 1.0),
        Some(d) if matches!(d.to_ascii_lowercase().as_str(), "all" | "virtual" | "desktop") => {
            ("all".to_string(), layout.virtual_bounds, 1.0)
        }
        Some(d) => {
            let Some(did) = resolve_display_id(&layout.displays, d) else {
                let avail: Vec<&str> = layout.displays.iter().map(|di| di.id.as_str()).collect();
                return Err(DesktopError::invalid_args(format!(
                    "Unknown display `{}`. Available displays: {}, or omit / pass \"all\" for full virtual desktop.",
                    crate::model::sanitize_error_token(d),
                    avail.join(", ")
                )));
            };
            let info = layout
                .displays
                .iter()
                .find(|di| di.id == did)
                .unwrap();
            (info.id.clone(), info.bounds, info.scale_factor)
        }
    };

    let cap_x = bounds.x.round() as i32;
    let cap_y = bounds.y.round() as i32;
    let cap_w = (bounds.width.round() as i32).clamp(1, 16384) as u32;
    let cap_h = (bounds.height.round() as i32).clamp(1, 16384) as u32;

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

    let (screenshot_base64, image_meta) = if let Some(ref priv_app) = params.private_app {
        let bgra = capture_private_windows_bgra(priv_app, cap_x, cap_y, cap_w, cap_h)?;
        capture_to_encoded_image(
            bgra,
            cap_w,
            cap_h,
            params.max_image_edge,
            params.image_format,
            params.max_image_bytes,
            effective_region,
        )
    } else {
        let (blt_x, blt_y, blt_w, blt_h, reg_off_x, reg_off_y, is_reg) =
            if let Some(reg) = effective_region {
                let rx = (reg.x.floor() as i64).clamp(0, cap_w as i64) as u32;
                let ry = (reg.y.floor() as i64).clamp(0, cap_h as i64) as u32;
                let rx2 = ((reg.x + reg.width).ceil() as i64).clamp(0, cap_w as i64) as u32;
                let ry2 = ((reg.y + reg.height).ceil() as i64).clamp(0, cap_h as i64) as u32;
                let cw = rx2.saturating_sub(rx);
                let ch = ry2.saturating_sub(ry);
                if cw < 24 || ch < 24 {
                    return Err(DesktopError::invalid_args(format!(
                        "Requested crop region is too small or outside display ({cw}x{ch})"
                    )));
                }
                (cap_x + rx as i32, cap_y + ry as i32, cw, ch, rx as f64, ry as f64, true)
            } else {
                (cap_x, cap_y, cap_w, cap_h, 0.0, 0.0, false)
            };

        let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
        if screen_dc.0.is_invalid() {
            return Err(DesktopError::state_unavailable("GetDC(NULL) failed"));
        }
        let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
        if mem_dc.0.is_invalid() {
            return Err(DesktopError::state_unavailable("CreateCompatibleDC failed"));
        }
        let (hbmp, bits_ptr) =
            create_top_down_dib(mem_dc.0, blt_w, blt_h).map_err(DesktopError::state_unavailable)?;
        let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
        let _sel_guard = unsafe { SelectedObjGuard::select(mem_dc.0, HGDIOBJ(hbmp.0)) };
        let blt_ok = unsafe {
            BitBlt(
                mem_dc.0,
                0,
                0,
                blt_w as i32,
                blt_h as i32,
                screen_dc.0,
                blt_x,
                blt_y,
                SRCCOPY,
            )
        };
        if blt_ok.is_err() {
            return Err(DesktopError::state_unavailable(
                "BitBlt desktop capture failed (workstation may be locked or on the secure desktop)",
            ));
        }
        let byte_len = (blt_w as usize) * (blt_h as usize) * 4;
        let slice = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
        let enc_res = capture_slice_to_encoded_image(
            slice,
            blt_w,
            blt_h,
            params.max_image_edge,
            params.image_format,
            params.max_image_bytes,
            None,
            true,
        );
        enc_res.map(|(b64, mut meta)| {
            if is_reg {
                meta.offset_x += reg_off_x;
                meta.offset_y += reg_off_y;
                meta.is_region = true;
            }
            (b64, meta)
        })
    }
    .map_err(|e| {
        if effective_region.is_some() {
            DesktopError::invalid_args(e.to_string())
        } else {
            DesktopError::state_unavailable(e.to_string())
        }
    })?;

    let unchanged = params.only_if_changed
        && params
            .since_image_hash
            .as_deref()
            .is_some_and(|h| !h.is_empty() && h == image_meta.image_hash);

    if !unchanged {
        session.put_screen_screenshot(bounds, Arc::new(image_meta.clone()));
    }

    Ok(crate::backend::ScreenCapture {
        display_id,
        bounds,
        scale_factor,
        displays: layout.displays,
        image_meta,
        screenshot_base64: if unchanged { String::new() } else { screenshot_base64 },
        unchanged,
    })
}

pub(super) fn create_top_down_dib(
    mem_dc: HDC,
    w: u32,
    h: u32,
) -> Result<(windows::Win32::Graphics::Gdi::HBITMAP, *mut c_void), String> {
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w as i32;
    bmi.bmiHeader.biHeight = -(h as i32); // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB.0;

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbmp = unsafe {
        CreateDIBSection(
            mem_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
    }
    .map_err(|e| format!("CreateDIBSection failed: {e}"))?;
    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
        }
        return Err("CreateDIBSection returned null pixel pointer".to_string());
    }
    Ok((hbmp, bits_ptr))
}

pub(super) fn capture_window_print_bgra(hwnd: HWND, w: u32, h: u32) -> Result<Vec<u8>, String> {
    if w < 24 || h < 24 {
        return Err(format!("Window bounds too small ({w}x{h})"));
    }
    let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
    if screen_dc.0.is_invalid() {
        return Err("GetDC(NULL) failed".to_string());
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return Err("CreateCompatibleDC failed".to_string());
    }
    let (hbmp, bits_ptr) = create_top_down_dib(mem_dc.0, w, h)?;
    let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
    let _sel_guard = unsafe { SelectedObjGuard::select(mem_dc.0, HGDIOBJ(hbmp.0)) };
    let mut pw_ok = unsafe { PrintWindow(hwnd, mem_dc.0, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() };
    let byte_len = (w as usize) * (h as usize) * 4;
    if pw_ok {
        let slice = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
        if slice.iter().all(|&b| b == 0) {
            pw_ok = false;
        }
    }
    if !pw_ok {
        return Err("PrintWindow returned empty/failed".to_string());
    }
    let bgra = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) }.to_vec();
    Ok(bgra)
}

pub(super) fn capture_private_windows_bgra(
    app_query: &str,
    cap_x: i32,
    cap_y: i32,
    cap_w: u32,
    cap_h: u32,
) -> Result<Vec<u8>, DesktopError> {
    let target = resolve_target_window(app_query, None)?;
    let mut wins: Vec<RawWindow> = enum_visible_windows()
        .into_iter()
        .filter(|w| w.pid == target.pid && !w.is_minimized && w.bounds.is_non_empty())
        .collect();
    if wins.is_empty() {
        return Err(DesktopError::state_unavailable(
            "No visible on-screen windows for private_app capture",
        ));
    }
    // EnumWindows returns top-most first; paint bottom-to-top onto black canvas.
    wins.reverse();
    let mut canvas = vec![0u8; (cap_w as usize) * (cap_h as usize) * 4];
    for px in canvas.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    let mut painted_any = false;
    for w in wins {
        let ww = (w.bounds.width.round() as i32).clamp(1, 8192) as u32;
        let wh = (w.bounds.height.round() as i32).clamp(1, 8192) as u32;
        let Ok(src) = capture_window_print_bgra(w.hwnd, ww, wh) else {
            continue;
        };
        painted_any = true;
        let wx = w.bounds.x.round() as i32;
        let wy = w.bounds.y.round() as i32;
        let x0 = wx.max(cap_x);
        let y0 = wy.max(cap_y);
        let x1 = (wx + ww as i32).min(cap_x + cap_w as i32);
        let y1 = (wy + wh as i32).min(cap_y + cap_h as i32);
        for sy in y0..y1 {
            let dst_y = (sy - cap_y) as usize;
            let src_y = (sy - wy) as usize;
            for sx in x0..x1 {
                let dst_x = (sx - cap_x) as usize;
                let src_x = (sx - wx) as usize;
                let s_off = (src_y * ww as usize + src_x) * 4;
                let d_off = (dst_y * cap_w as usize + dst_x) * 4;
                canvas[d_off] = src[s_off];
                canvas[d_off + 1] = src[s_off + 1];
                canvas[d_off + 2] = src[s_off + 2];
                canvas[d_off + 3] = 255;
            }
        }
    }
    if !painted_any {
        return Err(DesktopError::state_unavailable(
            "Private capture failed: PrintWindow could not render any window of the target app",
        ));
    }
    Ok(canvas)
}

pub(super) fn sample_live_cell_luma(hwnd: HWND, sx: i32, sy: i32, win_bounds: Rect) -> Option<u8> {
    let cell_w = (win_bounds.width / 16.0).round().clamp(4.0, 64.0) as u32;
    let cell_h = (win_bounds.height / 16.0).round().clamp(4.0, 64.0) as u32;
    let left = sx - (cell_w as i32) / 2;
    let top = sy - (cell_h as i32) / 2;
    let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
    if screen_dc.0.is_invalid() {
        return None;
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return None;
    }
    let (hbmp, bits_ptr) = create_top_down_dib(mem_dc.0, cell_w, cell_h).ok()?;
    let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
    let _sel_guard = unsafe { SelectedObjGuard::select(mem_dc.0, HGDIOBJ(hbmp.0)) };
    let ok = unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            cell_w as i32,
            cell_h as i32,
            screen_dc.0,
            left,
            top,
            SRCCOPY,
        )
    };
    if ok.is_err() || unsafe { !IsWindow(hwnd).as_bool() } {
        return None;
    }
    let byte_len = (cell_w as usize) * (cell_h as usize) * 4;
    let slice = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
    let mut sum = 0u64;
    let mut cnt = 0u64;
    for px in slice.as_chunks::<4>().0.iter().step_by(4) {
        let b = px[0] as u64;
        let g = px[1] as u64;
        let r = px[2] as u64;
        sum += (r * 30 + g * 59 + b * 11) / 100;
        cnt += 1;
    }
    Some((sum / cnt.max(1)) as u8)
}

pub(super) fn is_window_unoccluded_on_screen(hwnd: HWND, bounds: Rect) -> bool {
    if unsafe { IsIconic(hwnd).as_bool() } {
        return false;
    }
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) } as f64;
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) } as f64;
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) } as f64;
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) } as f64;
    if bounds.x < vx
        || bounds.y < vy
        || bounds.x + bounds.width > vx + vw
        || bounds.y + bounds.height > vy + vh
    {
        return false;
    }
    if unsafe { GetForegroundWindow() } != hwnd {
        return false;
    }
    let inset = 16.0_f64.min(bounds.width * 0.2).min(bounds.height * 0.2);
    let pts = [
        (bounds.x + bounds.width * 0.5, bounds.y + bounds.height * 0.5),
        (bounds.x + inset, bounds.y + inset),
        (bounds.x + bounds.width - inset, bounds.y + inset),
        (bounds.x + inset, bounds.y + bounds.height - inset),
        (bounds.x + bounds.width - inset, bounds.y + bounds.height - inset),
    ];
    for (px, py) in pts {
        let hit = unsafe { WindowFromPoint(POINT { x: px.round() as i32, y: py.round() as i32 }) };
        let root = unsafe { GetAncestor(hit, GA_ROOT) };
        if hit != hwnd && root != hwnd {
            return false;
        }
    }
    true
}

fn offset_rects(rects: &[Rect], ox: f64, oy: f64) -> Vec<Rect> {
    rects
        .iter()
        .map(|r| Rect {
            x: r.x - ox,
            y: r.y - oy,
            width: r.width,
            height: r.height,
        })
        .collect()
}

pub(super) fn capture_window_raw_bgra(
    hwnd: HWND,
    bounds: Rect,
    private_window_only: bool,
    mask_rects: &[Rect],
) -> Result<(Vec<u8>, u32, u32, f64, f64), String> {
    let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
    if screen_dc.0.is_invalid() {
        return Err("GetDC(NULL) failed".to_string());
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return Err("CreateCompatibleDC failed".to_string());
    }
    let full_w = (bounds.width.round() as i32).clamp(1, 8192) as u32;
    let full_h = (bounds.height.round() as i32).clamp(1, 8192) as u32;
    if !private_window_only && full_w >= 24 && full_h >= 24 && is_window_unoccluded_on_screen(hwnd, bounds) {
        if let Ok((hbmp, bits_ptr)) = create_top_down_dib(mem_dc.0, full_w, full_h) {
            let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
            let _sel_guard = unsafe { SelectedObjGuard::select(mem_dc.0, HGDIOBJ(hbmp.0)) };
            let blt_ok = unsafe {
                BitBlt(
                    mem_dc.0,
                    0,
                    0,
                    full_w as i32,
                    full_h as i32,
                    screen_dc.0,
                    bounds.x.round() as i32,
                    bounds.y.round() as i32,
                    SRCCOPY,
                )
            };
            if blt_ok.is_ok() {
                let byte_len = (full_w as usize) * (full_h as usize) * 4;
                let mut bgra = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) }.to_vec();
                if !mask_rects.is_empty() {
                    crate::image_enc::mask_password_rects(&mut bgra, full_w, full_h, mask_rects);
                }
                return Ok((bgra, full_w, full_h, 0.0, 0.0));
            }
        }
    }
    if full_w >= 24 && full_h >= 24 {
        if let Ok(mut bgra) = capture_window_print_bgra(hwnd, full_w, full_h) {
            if !mask_rects.is_empty() {
                crate::image_enc::mask_password_rects(&mut bgra, full_w, full_h, mask_rects);
            }
            return Ok((bgra, full_w, full_h, 0.0, 0.0));
        }
        if let Some((mut bgra, gw, gh)) = wgc::try_capture_wgc_bgra(hwnd) {
            if !mask_rects.is_empty() {
                crate::image_enc::mask_password_rects(&mut bgra, gw, gh, mask_rects);
            }
            return Ok((bgra, gw, gh, 0.0, 0.0));
        }
    }
    if private_window_only {
        return Err("Private window capture failed (PrintWindow and Windows Graphics Capture both unavailable; BitBlt fallback disabled in private_window_only mode)".to_string());
    }
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };

    let left = (bounds.x.round() as i32).max(vx);
    let top = (bounds.y.round() as i32).max(vy);
    let right = ((bounds.x + bounds.width).round() as i32).min(vx.saturating_add(vw));
    let bottom = ((bounds.y + bounds.height).round() as i32).min(vy.saturating_add(vh));
    let w = right.saturating_sub(left).max(0) as u32;
    let h = bottom.saturating_sub(top).max(0) as u32;
    if w < 24 || h < 24 {
        return Err(format!("Window bounds are off-screen or too small ({w}x{h})"));
    }
    let (hbmp, bits_ptr) = create_top_down_dib(mem_dc.0, w, h)?;
    let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
    let _sel_guard = unsafe { SelectedObjGuard::select(mem_dc.0, HGDIOBJ(hbmp.0)) };
    let blt_ok = unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            w as i32,
            h as i32,
            screen_dc.0,
            left,
            top,
            SRCCOPY,
        )
    };
    if blt_ok.is_err() {
        return Err("PrintWindow and BitBlt both failed".to_string());
    }
    let byte_len = (w as usize) * (h as usize) * 4;
    let mut bgra = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) }.to_vec();
    let cap_off_x = (left as f64) - bounds.x;
    let cap_off_y = (top as f64) - bounds.y;
    if !mask_rects.is_empty() {
        let adj_masks = offset_rects(mask_rects, cap_off_x, cap_off_y);
        crate::image_enc::mask_password_rects(&mut bgra, w, h, &adj_masks);
    }
    Ok((bgra, w, h, cap_off_x, cap_off_y))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn capture_window_image(
    hwnd: HWND,
    bounds: Rect,
    max_edge: u32,
    format: ImageFormat,
    max_bytes: usize,
    region: Option<Rect>,
    private_window_only: bool,
    mask_rects: &[Rect],
    som: Option<&SomOverlayContext<'_>>,
) -> Result<(String, ImageMeta), String> {
    let screen_dc = ScreenDcGuard(unsafe { GetDC(None) });
    if screen_dc.0.is_invalid() {
        return Err("GetDC(NULL) failed".to_string());
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return Err("CreateCompatibleDC failed".to_string());
    }

    // Fast path: when foreground, unoccluded, and not private_window_only, BitBlt directly
    // (cropping at BitBlt level if region is requested) and encode from the GDI DIB slice with zero copies.
    let full_w = (bounds.width.round() as i32).clamp(1, 8192) as u32;
    let full_h = (bounds.height.round() as i32).clamp(1, 8192) as u32;
    if !private_window_only && full_w >= 24 && full_h >= 24 && is_window_unoccluded_on_screen(hwnd, bounds) {
        let (blt_x, blt_y, blt_w, blt_h, reg_ox, reg_oy, is_reg) = if let Some(reg) = region {
            let rx = (reg.x.floor() as i64).clamp(0, full_w as i64) as u32;
            let ry = (reg.y.floor() as i64).clamp(0, full_h as i64) as u32;
            let rx2 = ((reg.x + reg.width).ceil() as i64).clamp(0, full_w as i64) as u32;
            let ry2 = ((reg.y + reg.height).ceil() as i64).clamp(0, full_h as i64) as u32;
            let cw = rx2.saturating_sub(rx);
            let ch = ry2.saturating_sub(ry);
            if cw >= 24 && ch >= 24 {
                (bounds.x.round() as i32 + rx as i32, bounds.y.round() as i32 + ry as i32, cw, ch, rx as f64, ry as f64, true)
            } else {
                (bounds.x.round() as i32, bounds.y.round() as i32, full_w, full_h, 0.0, 0.0, false)
            }
        } else {
            (bounds.x.round() as i32, bounds.y.round() as i32, full_w, full_h, 0.0, 0.0, false)
        };
        if let Ok((hbmp, bits_ptr)) = create_top_down_dib(mem_dc.0, blt_w, blt_h) {
            let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
            let _sel_guard = unsafe { SelectedObjGuard::select(mem_dc.0, HGDIOBJ(hbmp.0)) };
            let blt_ok = unsafe {
                BitBlt(
                    mem_dc.0,
                    0,
                    0,
                    blt_w as i32,
                    blt_h as i32,
                    screen_dc.0,
                    blt_x,
                    blt_y,
                    SRCCOPY,
                )
            };
            if blt_ok.is_ok() {
                let byte_len = (blt_w as usize) * (blt_h as usize) * 4;
                let slice_mut =
                    unsafe { std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), byte_len) };
                if !mask_rects.is_empty() {
                    let adj_masks = offset_rects(mask_rects, reg_ox, reg_oy);
                    crate::image_enc::mask_password_rects(slice_mut, blt_w, blt_h, &adj_masks);
                }
                let som_adj = som.map(|s| SomOverlayContext {
                    elements: s.elements,
                    window_bounds: s.window_bounds,
                    extra_offset_x: s.extra_offset_x + reg_ox,
                    extra_offset_y: s.extra_offset_y + reg_oy,
                });
                let res = capture_slice_to_encoded_image_with_som(
                    slice_mut,
                    blt_w,
                    blt_h,
                    max_edge,
                    format,
                    max_bytes,
                    None,
                    true,
                    som_adj.as_ref(),
                );
                if let Ok((b64, mut meta)) = res {
                    if is_reg {
                        meta.offset_x += reg_ox;
                        meta.offset_y += reg_oy;
                        meta.is_region = true;
                    }
                    return Ok((b64, meta));
                }
            }
        }
    }

    // PrintWindow + Windows Graphics Capture fallback for occluded, GPU-accelerated, or private_window_only captures.
    if full_w >= 24 && full_h >= 24 {
        if let Ok(mut bgra) = capture_window_print_bgra(hwnd, full_w, full_h) {
            if !mask_rects.is_empty() {
                crate::image_enc::mask_password_rects(&mut bgra, full_w, full_h, mask_rects);
            }
            return capture_slice_to_encoded_image_with_som(
                &bgra,
                full_w,
                full_h,
                max_edge,
                format,
                max_bytes,
                region,
                true,
                som,
            )
            .map_err(|e| e.to_string());
        }
        if let Some((mut bgra, gw, gh)) = wgc::try_capture_wgc_bgra(hwnd) {
            if !mask_rects.is_empty() {
                crate::image_enc::mask_password_rects(&mut bgra, gw, gh, mask_rects);
            }
            return capture_slice_to_encoded_image_with_som(
                &bgra,
                gw,
                gh,
                max_edge,
                format,
                max_bytes,
                region,
                true,
                som,
            )
            .map_err(|e| e.to_string());
        }
    }

    if private_window_only {
        return Err("Private window capture failed (PrintWindow and Windows Graphics Capture both unavailable; BitBlt fallback disabled in private_window_only mode)".to_string());
    }

    // Fallback: BitBlt against the virtual desktop intersection and preserve any clip offset.
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };

    let left = (bounds.x.round() as i32).max(vx);
    let top = (bounds.y.round() as i32).max(vy);
    let right = ((bounds.x + bounds.width).round() as i32).min(vx.saturating_add(vw));
    let bottom = ((bounds.y + bounds.height).round() as i32).min(vy.saturating_add(vh));
    let w = right.saturating_sub(left).max(0) as u32;
    let h = bottom.saturating_sub(top).max(0) as u32;
    if w < 24 || h < 24 {
        return Err(format!("Window bounds are off-screen or too small ({w}x{h})"));
    }

    let (hbmp, bits_ptr) = create_top_down_dib(mem_dc.0, w, h)?;
    let _bmp_guard = GdiObjGuard(HGDIOBJ(hbmp.0));
    let _sel_guard = unsafe { SelectedObjGuard::select(mem_dc.0, HGDIOBJ(hbmp.0)) };
    let blt_ok = unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            w as i32,
            h as i32,
            screen_dc.0,
            left,
            top,
            SRCCOPY,
        )
    };
    if blt_ok.is_err() {
        return Err("PrintWindow and BitBlt both failed".to_string());
    }
    let byte_len = (w as usize) * (h as usize) * 4;
    let mut bgra = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) }.to_vec();

    let cap_off_x = (left as f64) - bounds.x;
    let cap_off_y = (top as f64) - bounds.y;
    if !mask_rects.is_empty() {
        let adj_masks = offset_rects(mask_rects, cap_off_x, cap_off_y);
        crate::image_enc::mask_password_rects(&mut bgra, w, h, &adj_masks);
    }
    let adj_region = region.map(|r| Rect {
        x: r.x - cap_off_x,
        y: r.y - cap_off_y,
        width: r.width,
        height: r.height,
    });
    let som_adj = som.map(|s| SomOverlayContext {
        elements: s.elements,
        window_bounds: s.window_bounds,
        extra_offset_x: s.extra_offset_x + cap_off_x,
        extra_offset_y: s.extra_offset_y + cap_off_y,
    });
    let (b64, mut meta) = capture_slice_to_encoded_image_with_som(
        &bgra,
        w,
        h,
        max_edge,
        format,
        max_bytes,
        adj_region,
        true,
        som_adj.as_ref(),
    )
    .map_err(|e| e.to_string())?;
    meta.offset_x += cap_off_x;
    meta.offset_y += cap_off_y;
    Ok((b64, meta))
}

pub(super) fn is_chromium_window(exe_stem: &str, class_name: &str) -> bool {
    if class_name.eq_ignore_ascii_case("Chrome_WidgetWin_1") {
        return true;
    }
    matches!(
        exe_stem.to_ascii_lowercase().as_str(),
        "chrome" | "msedge" | "brave" | "chromium" | "vivaldi" | "opera" | "arc"
    )
}

pub(super) fn warm_chromium_accessibility(hwnd: HWND) {
    const WM_GETOBJECT_MSG: u32 = 0x003D;
    const OBJID_CLIENT_ID: isize = -4;
    let mut res = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(
            hwnd,
            WM_GETOBJECT_MSG,
            WPARAM(0),
            LPARAM(OBJID_CLIENT_ID),
            SMTO_ABORTIFHUNG,
            200,
            Some(&mut res),
        );
    }
}

pub fn get_app_state(
    params: &GetStateParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<AppSnapshot, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;
    let mut win = resolve_target_window(&params.app, params.window_id)?;
    assert_window_responds(win.hwnd, &params.app)?;
    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(&win.exe_stem, &win.title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Capture blocked for sensitive credential/security application.",
        ));
    }
    safety::check_app_scope(&win.exe_stem, &win.title, &cfg.allowed_apps)?;

    let wid = hwnd_to_i64(win.hwnd);
    let mut elements = Vec::new();
    let mut lines = Vec::new();
    let mut focused_summary = None;
    let mut selected_text = None;
    let mut note_parts: Vec<String> = Vec::new();
    let mut visited = 0usize;
    let mut truncated_by_nodes = false;
    let mut truncated_by_depth = false;
    let mut id_counts: HashMap<String, usize> = HashMap::new();

    if params.include_ax {
        let is_chromium = is_chromium_window(&win.exe_stem, &win.class_name);
        let (uia, req, use_subtree) = if is_chromium {
            let (u, r) = create_uia_and_cache()?;
            (u, r, false)
        } else {
            let (u, r) = create_uia_and_subtree_cache()?;
            (u, r, true)
        };
        let root = unsafe { uia.ElementFromHandleBuildCache(win.uia_hwnd, &req) }.map_err(|e| {
            DesktopError::state_unavailable(format!("ElementFromHandleBuildCache failed: {e}"))
        })?;
        let uia_wid = hwnd_to_i64(win.uia_hwnd);
        walk_uia_tree(
            &root,
            &req,
            use_subtree,
            win.pid,
            false,
            params.interactive_only,
            "",
            uia_wid,
            win.bounds,
            0,
            params.max_tree_depth,
            params.max_tree_nodes,
            params.text_limit,
            &mut visited,
            &mut id_counts,
            &mut elements,
            Some(&mut lines),
            &mut truncated_by_nodes,
            &mut truncated_by_depth,
        );

        // Cold Chromium windows without `--force-renderer-accessibility` may expose only browser
        // chrome on the first UIA walk until WM_GETOBJECT / renderer accessibility warms up.
        if !truncated_by_nodes
            && !truncated_by_depth
            && is_chromium
            && !elements.iter().any(|e| e.role == "Document")
        {
            warm_chromium_accessibility(win.hwnd);
            for delay_ms in [120u64, 180, 220, 280] {
                std::thread::sleep(Duration::from_millis(delay_ms));
                if let Ok(retry_root) = unsafe { uia.ElementFromHandleBuildCache(win.uia_hwnd, &req) } {
                    elements.clear();
                    lines.clear();
                    id_counts.clear();
                    visited = 0;
                    truncated_by_nodes = false;
                    truncated_by_depth = false;
                    walk_uia_tree(
                        &retry_root,
                        &req,
                        false,
                        win.pid,
                        false,
                        params.interactive_only,
                        "",
                        uia_wid,
                        win.bounds,
                        0,
                        params.max_tree_depth,
                        params.max_tree_nodes,
                        params.text_limit,
                        &mut visited,
                        &mut id_counts,
                        &mut elements,
                        Some(&mut lines),
                        &mut truncated_by_nodes,
                        &mut truncated_by_depth,
                    );
                    if elements.iter().any(|e| e.role == "Document")
                        || truncated_by_nodes
                        || truncated_by_depth
                    {
                        break;
                    }
                }
            }
            if !truncated_by_nodes
                && !truncated_by_depth
                && !elements.iter().any(|e| e.role == "Document")
            {
                note_parts.push(
                    "Warning: Chromium renderer accessibility tree was not ready (no Document node exposed); retry `get_app_state` or `wait_for_state` if page content is still loading."
                        .into(),
                );
            }
        }

        // Also capture owned popup / menu windows for this process if open, deduplicating against
        // elements already exposed in the main window tree (e.g., Chrome context menus).
        let mut seen_rids: HashSet<Vec<i32>> = elements
            .iter()
            .filter(|e| !e.runtime_id.is_empty())
            .map(|e| e.runtime_id.clone())
            .collect();
        let mut seen_sigs: HashSet<(String, String, i64, i64)> = elements
            .iter()
            .filter_map(|e| {
                e.bounds.map(|b| {
                    (
                        e.role.clone(),
                        e.name.clone(),
                        b.x.round() as i64,
                        b.y.round() as i64,
                    )
                })
            })
            .collect();

        let popups = enum_process_popups(win.pid, win.hwnd);
        for (pop_hwnd, pop_title) in popups {
            if elements.len() >= params.max_tree_nodes {
                truncated_by_nodes = true;
                break;
            }
            if let Ok(pop_root) = unsafe { uia.ElementFromHandleBuildCache(pop_hwnd, &req) } {
                let mut pvisited = 0usize;
                let mut pop_elements = Vec::new();
                let mut pop_id_counts: HashMap<String, usize> = HashMap::new();
                let remaining = params.max_tree_nodes.saturating_sub(elements.len());
                walk_uia_tree(
                    &pop_root,
                    &req,
                    use_subtree,
                    win.pid,
                    false,
                    params.interactive_only,
                    "",
                    hwnd_to_i64(pop_hwnd),
                    win.bounds,
                    0,
                    params.max_tree_depth,
                    remaining,
                    params.text_limit,
                    &mut pvisited,
                    &mut pop_id_counts,
                    &mut pop_elements,
                    None,
                    &mut truncated_by_nodes,
                    &mut truncated_by_depth,
                );
                visited += pvisited;

                let mut deduped = Vec::new();
                for el in pop_elements {
                    let rid_dup = !el.runtime_id.is_empty() && seen_rids.contains(&el.runtime_id);
                    let sig = el.bounds.map(|b| {
                        (
                            el.role.clone(),
                            el.name.clone(),
                            b.x.round() as i64,
                            b.y.round() as i64,
                        )
                    });
                    let sig_dup = sig.as_ref().is_some_and(|s| seen_sigs.contains(s));
                    if rid_dup || sig_dup {
                        continue;
                    }
                    deduped.push((el, sig));
                }

                let has_meaningful = deduped.iter().any(|(e, _)| {
                    !is_non_clickable_role(&e.role) || !e.name.is_empty() || !e.actions.is_empty()
                });
                if !has_meaningful {
                    continue;
                }

                lines.push(format!(
                    "\nPopup window [{}] \"{}\":",
                    hwnd_to_i64(pop_hwnd),
                    redact_secrets_in_text(&pop_title)
                ));
                for (mut el, sig) in deduped {
                    if elements.len() >= params.max_tree_nodes {
                        truncated_by_nodes = true;
                        break;
                    }
                    let new_idx = elements.len() + 1;
                    let base_key = format!("{}\0{}\0{}", el.role, el.automation_id, el.name_digest);
                    let occ = {
                        let c = id_counts.entry(base_key).or_insert(0);
                        *c += 1;
                        *c
                    };
                    el.index = new_idx;
                    el.element_id = compute_logical_element_id(
                        &el.role,
                        &el.automation_id,
                        &el.name_digest,
                        occ,
                    );
                    if !el.runtime_id.is_empty() {
                        seen_rids.insert(el.runtime_id.clone());
                    }
                    if let Some(s) = sig {
                        seen_sigs.insert(s);
                    }
                    lines.push(format_element_line(1, &el, win.bounds));
                    elements.push(el);
                }
            }
        }

        let (f, s) = read_focus_and_selection(&uia, win.pid, params.text_limit);
        focused_summary = f;
        selected_text = s;
    } else {
        note_parts.push("AX skipped (include_ax=false).".into());
    }

    // Re-read the live Win32 window title; only spin-wait Chromium title sync when empty/loading.
    let mut fresh_title = get_window_text_str(win.hwnd);
    if is_chromium_window(&win.exe_stem, &win.class_name)
        && (fresh_title.trim().is_empty()
            || fresh_title.eq_ignore_ascii_case("untitled")
            || fresh_title.to_ascii_lowercase().contains("loading"))
    {
        if let Some(doc_name) = elements
            .iter()
            .find(|e| e.role == "Document" && !e.name.trim().is_empty())
            .map(|e| e.name.trim().to_string())
        {
            for _ in 0..5 {
                if fresh_title.contains(&doc_name) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
                let updated = get_window_text_str(win.hwnd);
                if !updated.is_empty() {
                    fresh_title = updated;
                }
            }
        }
    }
    if !fresh_title.is_empty() {
        win.title = redact_secrets_in_text(&fresh_title).into_owned();
        if let Some(root_el) = elements.first_mut() {
            if root_el.index == 1 && root_el.role == "Window" {
                let limited = limit_text(&win.title, params.text_limit);
                if root_el.name != limited {
                    root_el.name = limited;
                    root_el.name_digest = name_digest(&root_el.name);
                    if !lines.is_empty() {
                        lines[0] = format_element_line(0, root_el, win.bounds);
                    }
                }
            }
        }
    }

    let prev_cached = session.get_by_window_id(wid);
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

    let password_mask_rects: Vec<Rect> = if cfg.safety_mode.is_active() {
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
    let need_raw_pixels = params.include_ocr || want_diff_crop;

    let mut image_meta = None;
    let mut screenshot_base64 = None;
    let mut ocr_added = false;
    if params.include_screenshot || params.include_ocr {
        if win.is_minimized {
            if params.include_screenshot {
                note_parts.push("Window is minimized; screenshot skipped.".into());
            }
            if params.include_ocr {
                note_parts.push("Window is minimized; OCR skipped.".into());
            }
        } else if need_raw_pixels {
            match capture_window_raw_bgra(
                win.hwnd,
                win.bounds,
                params.private_window_only,
                &password_mask_rects,
            ) {
                Ok((bgra, cap_w, cap_h, cap_ox, cap_oy)) => {
                    if params.include_ocr {
                        let mut rgba = bgra.clone();
                        crate::image_enc::bgra_to_rgba_in_place(&mut rgba);
                        let ocr_bounds = Rect {
                            x: win.bounds.x + cap_ox,
                            y: win.bounds.y + cap_oy,
                            width: cap_w as f64,
                            height: cap_h as f64,
                        };
                        let ocr_recs = crate::ocr::recognize_text_from_rgba(
                            &rgba,
                            cap_w,
                            cap_h,
                            ocr_bounds,
                            wid,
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
                            extra_offset_x: cap_ox,
                            extra_offset_y: cap_oy,
                        });
                        let adj_region = effective_region.map(|r| Rect {
                            x: r.x - cap_ox,
                            y: r.y - cap_oy,
                            width: r.width,
                            height: r.height,
                        });
                        match capture_slice_to_encoded_image_with_som(
                            &bgra,
                            cap_w,
                            cap_h,
                            params.max_image_edge,
                            params.image_format,
                            params.max_image_bytes,
                            adj_region,
                            true,
                            som_ctx.as_ref(),
                        ) {
                            Ok((mut b64, mut meta)) => {
                                meta.offset_x += cap_ox;
                                meta.offset_y += cap_oy;
                                if want_diff_crop {
                                    if let Some(prev_im) =
                                        prev_cached.as_ref().and_then(|p| p.image_meta.as_ref())
                                    {
                                        let (regions, ratio) =
                                            crate::image_enc::compute_changed_regions(
                                                &prev_im.patch_grid,
                                                &meta.patch_grid,
                                                meta.width,
                                                meta.height,
                                                24,
                                            );
                                        if !regions.is_empty() && ratio < 0.75 {
                                            if let Some(crop_r) =
                                                crate::image_enc::compute_diff_crop_rect(
                                                    &regions, &meta, cap_w, cap_h,
                                                )
                                            {
                                                let local_crop = Rect {
                                                    x: crop_r.x - cap_ox,
                                                    y: crop_r.y - cap_oy,
                                                    width: crop_r.width,
                                                    height: crop_r.height,
                                                };
                                                if let Ok((crop_b64, mut crop_meta)) =
                                                    capture_slice_to_encoded_image_with_som(
                                                        &bgra,
                                                        cap_w,
                                                        cap_h,
                                                        params.max_image_edge,
                                                        params.image_format,
                                                        params.max_image_bytes,
                                                        Some(local_crop),
                                                        true,
                                                        som_ctx.as_ref(),
                                                    )
                                                {
                                                    crop_meta.offset_x += cap_ox;
                                                    crop_meta.offset_y += cap_oy;
                                                    crop_meta.changed_regions = regions;
                                                    crop_meta.changed_ratio = Some(ratio);
                                                    b64 = crop_b64;
                                                    meta = crop_meta;
                                                }
                                            }
                                        }
                                    }
                                }
                                screenshot_base64 = Some(b64);
                                image_meta = Some(meta);
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                if effective_region.is_some() {
                                    return Err(DesktopError::invalid_args(msg));
                                }
                                if !params.include_ax && !ocr_added {
                                    return Err(DesktopError::state_unavailable(msg));
                                }
                                note_parts.push(format!("Screenshot unavailable: {msg}"));
                            }
                        }
                    }
                }
                Err(msg) => {
                    if params.include_screenshot && !params.include_ax && !params.include_ocr {
                        return Err(DesktopError::state_unavailable(msg));
                    }
                    note_parts.push(format!("Capture unavailable: {msg}"));
                }
            }
        } else {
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
            match capture_window_image(
                win.hwnd,
                win.bounds,
                params.max_image_edge,
                params.image_format,
                params.max_image_bytes,
                effective_region,
                params.private_window_only,
                &password_mask_rects,
                som_ctx.as_ref(),
            ) {
                Ok((b64, meta)) => {
                    screenshot_base64 = Some(b64);
                    image_meta = Some(meta);
                }
                Err(msg) => {
                    if effective_region.is_some() {
                        return Err(DesktopError::invalid_args(msg));
                    }
                    if !params.include_ax {
                        return Err(DesktopError::state_unavailable(msg));
                    }
                    note_parts.push(format!("Screenshot unavailable: {msg}"));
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
            note_parts.push(
                "diff_only requested without a matching cached baseline; returned full accessibility tree."
                    .into(),
            );
            full_tree_text
        }
    } else {
        full_tree_text
    };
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
                .map(|c| compute_ax_delta_summary(&c.elements, &elements))
        }
    } else {
        None
    };

    let ax_matches = params.since_tree_hash.is_some_and(|h| params.include_ax && h == tree_hash);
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

    let app_display = if let Some(ref tb) = win.taskbar_label {
        tb.clone()
    } else if !win.exe_stem.is_empty() {
        win.exe_stem.clone()
    } else {
        params.app.clone()
    };

    let image_meta_arc = image_meta.clone().map(Arc::new);
    if params.include_ax || ocr_added {
        session.put_ax_snapshot(CachedAppState {
            app_key: SessionStore::normalize_key(&params.app),
            app_name: app_display.clone(),
            pid: win.pid,
            window_id: wid,
            window_bounds: win.bounds,
            image_meta: image_meta_arc,
            elements: Arc::new(elements.clone()),
            tree_hash,
            ax_valid: true,
            updated_at: Instant::now(),
            process_start_time: win.process_start_time,
            last_unverified_action_sig: prev_cached.and_then(|c| c.last_unverified_action_sig),
        });
    } else if !session.update_screenshot_only(&params.app, wid, win.bounds, image_meta_arc.clone()) {
        session.put(CachedAppState {
            app_key: SessionStore::normalize_key(&params.app),
            app_name: app_display.clone(),
            pid: win.pid,
            window_id: wid,
            window_bounds: win.bounds,
            image_meta: image_meta_arc,
            elements: Arc::new(Vec::new()),
            tree_hash: 0,
            ax_valid: false,
            updated_at: Instant::now(),
            process_start_time: win.process_start_time,
            last_unverified_action_sig: None,
        });
    }

    let mut cursor_pt = POINT::default();
    let cursor_pos = if unsafe { GetCursorPos(&mut cursor_pt) }.is_ok() {
        Some((cursor_pt.x, cursor_pt.y))
    } else {
        None
    };
    let mut gti = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let tid = unsafe { GetWindowThreadProcessId(win.hwnd, None) };
    let caret_rect = if tid != 0 && unsafe { GetGUIThreadInfo(tid, &mut gti) }.is_ok()
        && (gti.rcCaret.right > gti.rcCaret.left || gti.rcCaret.bottom > gti.rcCaret.top)
    {
        Some(Rect {
            x: gti.rcCaret.left as f64,
            y: gti.rcCaret.top as f64,
            width: (gti.rcCaret.right - gti.rcCaret.left).max(1) as f64,
            height: (gti.rcCaret.bottom - gti.rcCaret.top).max(1) as f64,
        })
    } else {
        None
    };

    Ok(AppSnapshot {
        app_name: app_display,
        pid: win.pid,
        window: WindowInfo {
            window_id: wid,
            pid: win.pid,
            title: win.title,
            class_name: win.class_name,
            bounds: win.bounds,
            is_focused: win.is_focused,
            is_minimized: win.is_minimized,
            is_maximized: win.is_maximized,
            is_popup: !win.owner.0.is_null(),
            is_elevated: win.is_elevated,
            display_id: win.display_id,
            scale_factor: win.scale_factor,
        },
        focused_summary,
        selected_text,
        tree_text: if unchanged { String::new() } else { tree_text },
        elements,
        image_meta,
        screenshot_base64: if unchanged { None } else { screenshot_base64 },
        ax_included: (params.include_ax || ocr_added) && !unchanged,
        tree_hash,
        truncated: truncated_by_nodes || truncated_by_depth,
        truncated_by_nodes,
        truncated_by_depth,
        visited_nodes: visited,
        note: if note_parts.is_empty() {
            None
        } else {
            Some(note_parts.join(" "))
        },
        captured_at: Instant::now(),
        unchanged,
        ax_delta_summary,
        cursor_pos,
        cursor_shape: None,
        caret_rect,
        diff_only_rendered,
        delimit_untrusted: cfg.delimit_untrusted_content,
    })
}

