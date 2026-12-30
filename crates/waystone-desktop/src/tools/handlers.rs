use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use crate::backend::{self, AnnotateAction, AnnotateParams, AnnotationItem, CaptureScreenParams, ClickParams, ClipboardParams, DesktopConfig, DragParams, ElementAtPointParams, FocusWindowParams, FocusedElementParams, GetStateParams, HoverParams, ManageWindowParams, MoveWindowParams, PressKeyParams, QueryParams, ScrollParams, SecondaryActionParams, SetValueParams, TypeTextParams};
use crate::image_enc::{ImageFormat, DEFAULT_MAX_IMAGE_BYTES};
use crate::model::{format_snapshot_header, ActionReceipt, CoordSpace, DeliveryStatus, DesktopContent, DesktopError, DesktopToolResult, Rect, RegionSpec, ReturnStateMode, TextLimit};
use crate::overlay_render::AnnotationShape;
use crate::safety;
use crate::session::SessionStore;
use super::{parse::*, trace, worker::run_desktop_blocking, batch::execute_batch_actions};

fn parse_region_arg(args: &Value) -> Result<(Option<Rect>, Option<RegionSpec>), DesktopError> {
    let Some(reg_val) = args.get("region").filter(|v| !v.is_null()) else {
        return Ok((None, None));
    };
    let Some(obj) = reg_val.as_object() else {
        return Err(DesktopError::invalid_args(
            "`region` must be an object with x, y, width, height",
        ));
    };
    let (Some(rx), Some(ry), Some(rw), Some(rh)) = (
        obj.get("x").and_then(|v| v.as_f64()).filter(|v| v.is_finite()),
        obj.get("y").and_then(|v| v.as_f64()).filter(|v| v.is_finite()),
        obj.get("width").and_then(|v| v.as_f64()).filter(|v| v.is_finite()),
        obj.get("height").and_then(|v| v.as_f64()).filter(|v| v.is_finite()),
    ) else {
        return Err(DesktopError::invalid_args(
            "`region` requires finite numeric `x`, `y`, `width`, and `height`",
        ));
    };
    let coord_space = CoordSpace::parse(opt_str(reg_val, "coord_space").as_deref())?;
    let screenshot_id = opt_str(reg_val, "screenshot_id");
    if rw <= 0.0 || rh <= 0.0 {
        return Err(DesktopError::invalid_args(
            "`region` width and height must be > 0",
        ));
    }
    if coord_space == CoordSpace::Window {
        if rx < 0.0 || ry < 0.0 {
            return Err(DesktopError::invalid_args(
                "`region` x and y must be >= 0 (relative to the captured origin)",
            ));
        }
        if rw < 24.0 || rh < 24.0 {
            return Err(DesktopError::invalid_args(
                "`region` width and height must be >= 24",
            ));
        }
        return Ok((
            Some(Rect {
                x: rx,
                y: ry,
                width: rw,
                height: rh,
            }),
            None,
        ));
    }
    Ok((
        None,
        Some(RegionSpec {
            rect: Rect {
                x: rx,
                y: ry,
                width: rw,
                height: rh,
            },
            coord_space,
            screenshot_id,
        }),
    ))
}
pub(super) fn snapshot_to_result(
    snap: crate::model::AppSnapshot,
    extra_prefix: Option<&ActionReceipt>,
) -> DesktopToolResult {
    let mut text = String::new();
    if let Some(r) = extra_prefix {
        text.push_str(&r.message);
        text.push_str("\n\n");
    }
    text.push_str(&format_snapshot_header(&snap));

    let mut content = vec![DesktopContent::Text(text)];
    if let Some(b64) = snap.screenshot_base64 {
        let mime_type = snap
            .image_meta
            .as_ref()
            .map(|m| m.mime_type.clone())
            .unwrap_or_else(|| "image/jpeg".to_string());
        content.push(DesktopContent::Image {
            data: b64,
            mime_type,
        });
    }

    let structured = extra_prefix.map(|r| {
        json!({
            "delivery": r.delivery,
            "via": r.via,
            "window_id": r.window_id,
        })
    });

    DesktopToolResult {
        content,
        is_error: false,
        structured_content: structured,
    }
}

pub(super) fn resolve_cached_pid(
    app: &str,
    window_id: Option<i64>,
    session: &SessionStore,
) -> Option<u32> {
    if let Some(wid) = window_id {
        if let Some(c) = session.get_by_window_id(wid) {
            if c.pid > 0 {
                return Some(c.pid);
            }
        }
    }
    if !app.is_empty() {
        if let Some(c) = session.get(app) {
            if c.pid > 0 {
                return Some(c.pid);
            }
        }
    }
    None
}

fn capture_action_baseline(
    app: &str,
    window_id: Option<i64>,
    return_state: ReturnStateMode,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Option<crate::settle::EventBaseline> {
    if !cfg.event_settle || return_state == ReturnStateMode::None {
        return None;
    }
    resolve_cached_pid(app, window_id, session)
        .and_then(|pid| crate::settle::snapshot_baseline(pid, true))
}

pub(super) fn attach_settle_meta(
    res: &mut DesktopToolResult,
    outcome: Option<&crate::settle::Outcome>,
) {
    let Some(out) = outcome else {
        return;
    };
    let obj = res
        .structured_content
        .get_or_insert_with(|| json!({}));
    if let Some(map) = obj.as_object_mut() {
        map.insert("settle_ms".into(), json!(out.after.as_millis() as u64));
        map.insert("settle_reason".into(), json!(out.reason.as_str()));
        map.insert("settle_events".into(), json!(out.events));
    }
}

pub(super) async fn finish_action(
    app: String,
    action_sig: String,
    mut receipt: ActionReceipt,
    mode: ReturnStateMode,
    cfg: DesktopConfig,
    session: Arc<SessionStore>,
    baseline: Option<crate::settle::EventBaseline>,
) -> DesktopToolResult {
    let _ = app;
    if mode == ReturnStateMode::None {
        let is_verified = receipt.delivery == DeliveryStatus::DeliveredVerified;
        if session.record_action_outcome(receipt.window_id, action_sig.clone(), is_verified) {
            receipt.message.push_str(
                " [Warning: repeated identical unverified action had no observed effect -- inspect state or try an alternative element/method.]",
            );
        }
        return DesktopToolResult {
            content: vec![DesktopContent::Text(receipt.message.clone())],
            is_error: false,
            structured_content: Some(json!({
                "delivery": receipt.delivery,
                "via": receipt.via,
                "window_id": receipt.window_id,
            })),
        };
    }

    let include_screenshot = mode == ReturnStateMode::Full;
    let receipt_wid = receipt.window_id;
    let make_params = |with_ax: bool, with_shot: bool| GetStateParams {
        app: app.clone(),
        window_id: Some(receipt_wid),
        include_ax: with_ax,
        include_screenshot: with_shot,
        text_limit: TextLimit::Default500,
        max_tree_nodes: 1200,
        max_tree_depth: 64,
        max_image_edge: cfg.default_max_image_edge,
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
    };

    let finalize_outcome = |receipt: &mut ActionReceipt| {
        let is_verified = receipt.delivery == DeliveryStatus::DeliveredVerified;
        if session.record_action_outcome(receipt.window_id, action_sig.clone(), is_verified) {
            receipt.message.push_str(
                " [Warning: repeated identical unverified action had no observed effect -- inspect state or try an alternative element/method.]",
            );
        }
    };

    if receipt.settle_after_action {
        let mut settle_outcome: Option<crate::settle::Outcome> = None;
        if let Some(b) = baseline {
            let outcome = crate::settle::wait_settle_async(b, Duration::from_millis(650)).await;
            settle_outcome = Some(outcome);
            if matches!(
                outcome.reason,
                crate::settle::Reason::Quiet | crate::settle::Reason::Limit
            ) {
                let params = make_params(true, include_screenshot);
                let cfg_p = cfg.clone();
                let s2 = Arc::clone(&session);
                match run_desktop_blocking(move || backend::get_app_state(&params, &cfg_p, &s2))
                    .await
                {
                    Ok(Ok(snap)) => {
                        let hash_changed = snap.tree_hash != 0
                            && receipt
                                .pre_action_tree_hash
                                .is_some_and(|bh| bh != snap.tree_hash);
                        if receipt.allow_hash_verification
                            && receipt.delivery == DeliveryStatus::DeliveredUnverified
                            && (hash_changed || outcome.events > 0)
                        {
                            receipt.delivery = DeliveryStatus::DeliveredVerified;
                        }
                        finalize_outcome(&mut receipt);
                        let mut out = snapshot_to_result(snap, Some(&receipt));
                        attach_settle_meta(&mut out, settle_outcome.as_ref());
                        return out;
                    }
                    Ok(Err(err)) => {
                        finalize_outcome(&mut receipt);
                        let mut out = DesktopToolResult {
                            content: vec![DesktopContent::Text(format!(
                                "{}\n\nNote: post-action refresh failed: {}",
                                receipt.message, err.message
                            ))],
                            is_error: false,
                            structured_content: Some(json!({
                                "delivery": receipt.delivery,
                                "via": receipt.via,
                                "window_id": receipt.window_id,
                                "observation_error": err.message,
                            })),
                        };
                        attach_settle_meta(&mut out, settle_outcome.as_ref());
                        return out;
                    }
                    Err(join_err) => {
                        return DesktopToolResult::from_error(&DesktopError::action_failed(
                            format!("Worker join error: {join_err}"),
                        ))
                    }
                }
            }
        }

        // Fallback path (silent app, NoReaction, or event settle disabled):
        // existing tree-hash polling loop, skipping the initial 45ms sleep if
        // `NoReaction` already waited the reaction window.
        let mut backoff_ms = 45u64;
        let already_waited_ms = settle_outcome
            .map(|o| o.after.as_millis() as u64)
            .unwrap_or(0);
        if already_waited_ms < 45 {
            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        }
        let rem_budget_ms = 700u64.saturating_sub(already_waited_ms).max(180);
        let deadline = Instant::now() + Duration::from_millis(rem_budget_ms);
        let mut saw_change = receipt.pre_action_tree_hash.is_none();
        let mut prev_hash: Option<u64> = None;
        let mut last_snap: Option<crate::model::AppSnapshot> = None;
        loop {
            let p = make_params(true, false);
            let cfg_p = cfg.clone();
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::get_app_state(&p, &cfg_p, &s2)).await {
                Ok(Ok(mut snap)) => {
                    let h = snap.tree_hash;
                    if receipt
                        .pre_action_tree_hash
                        .is_some_and(|bh| bh != h)
                    {
                        saw_change = true;
                        if receipt.allow_hash_verification
                            && receipt.delivery == DeliveryStatus::DeliveredUnverified
                        {
                            receipt.delivery = DeliveryStatus::DeliveredVerified;
                        }
                    }
                    let settled = (saw_change && prev_hash == Some(h)) || Instant::now() >= deadline;
                    if settled {
                        if !saw_change {
                            receipt.message.push_str(
                                " (Note: viewport tree did not visibly change within 700ms; state may still lag -- re-read with `get_app_state` if needed.)",
                            );
                        }
                        finalize_outcome(&mut receipt);
                        if include_screenshot && snap.screenshot_base64.is_none() {
                            let p2 = make_params(false, true);
                            let cfg_p2 = cfg.clone();
                            let s3 = Arc::clone(&session);
                            if let Ok(Ok(shot_snap)) =
                                run_desktop_blocking(move || backend::get_app_state(&p2, &cfg_p2, &s3))
                                    .await
                            {
                                snap.screenshot_base64 = shot_snap.screenshot_base64;
                                snap.image_meta = shot_snap.image_meta;
                            }
                        }
                        let mut out = snapshot_to_result(snap, Some(&receipt));
                        attach_settle_meta(&mut out, settle_outcome.as_ref());
                        return out;
                    }
                    prev_hash = Some(h);
                    last_snap = Some(snap);
                }
                Ok(Err(err)) => {
                    finalize_outcome(&mut receipt);
                    if let Some(snap) = last_snap {
                        let mut out = snapshot_to_result(snap, Some(&receipt));
                        attach_settle_meta(&mut out, settle_outcome.as_ref());
                        return out;
                    }
                    let mut out = DesktopToolResult {
                        content: vec![DesktopContent::Text(format!(
                            "{}\n\nNote: post-action refresh failed: {}",
                            receipt.message, err.message
                        ))],
                        is_error: false,
                        structured_content: Some(json!({
                            "delivery": receipt.delivery,
                            "via": receipt.via,
                            "window_id": receipt.window_id,
                            "observation_error": err.message,
                        })),
                    };
                    attach_settle_meta(&mut out, settle_outcome.as_ref());
                    return out;
                }
                Err(join_err) => {
                    return DesktopToolResult::from_error(&DesktopError::action_failed(format!(
                        "Worker join error: {join_err}"
                    )))
                }
            }
            backoff_ms = match backoff_ms {
                0..=45 => 90,
                _ => 150,
            };
            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        }
    }

    let params = make_params(true, include_screenshot);
    let cfg_p = cfg.clone();
    let s2 = Arc::clone(&session);
    match run_desktop_blocking(move || backend::get_app_state(&params, &cfg_p, &s2)).await {
        Ok(Ok(snap)) => {
            if receipt.allow_hash_verification
                && receipt.delivery == DeliveryStatus::DeliveredUnverified
                && snap.tree_hash != 0
                && receipt.pre_action_tree_hash.is_some_and(|bh| bh != snap.tree_hash)
            {
                receipt.delivery = DeliveryStatus::DeliveredVerified;
            }
            finalize_outcome(&mut receipt);
            snapshot_to_result(snap, Some(&receipt))
        }
        Ok(Err(err)) => {
            finalize_outcome(&mut receipt);
            DesktopToolResult {
                content: vec![DesktopContent::Text(format!(
                    "{}\n\nNote: post-action refresh failed: {}",
                    receipt.message, err.message
                ))],
                is_error: false,
                structured_content: Some(json!({
                    "delivery": receipt.delivery,
                    "via": receipt.via,
                    "window_id": receipt.window_id,
                    "observation_error": err.message,
                })),
            }
        }
        Err(join_err) => DesktopToolResult::from_error(&DesktopError::action_failed(format!(
            "Worker join error: {join_err}"
        ))),
    }
}

fn summarize_tool_result(res: &DesktopToolResult) -> String {
    let raw = res
        .content
        .iter()
        .find_map(|c| match c {
            DesktopContent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .unwrap_or("");
    let normalized: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    match normalized.char_indices().nth(160) {
        Some((idx, _)) => format!("{}...", &normalized[..idx]),
        None => normalized,
    }
}

pub async fn execute_tool(
    tool_name: &str,
    args: Value,
    mut cfg: DesktopConfig,
    session: Arc<SessionStore>,
    kill_latched: Arc<AtomicBool>,
) -> DesktopToolResult {
    if cfg.kill_latched.is_none() {
        cfg.kill_latched = Some(Arc::clone(&kill_latched));
    }
    if tool_name == "get_action_log" {
        return execute_tool_inner(tool_name, args, cfg, session, kill_latched).await;
    }
    let start_t = Instant::now();
    let trace_app = opt_str(&args, "app").unwrap_or_default();
    let arg_wid = opt_i64(&args, "window_id").ok().flatten();
    let clip_action = (tool_name == "clipboard")
        .then(|| opt_str(&args, "action").unwrap_or_default().to_ascii_lowercase());
    let res = execute_tool_inner(tool_name, args, cfg, session, kill_latched).await;
    let trace_wid = res
        .structured_content
        .as_ref()
        .and_then(|sc| sc.get("window_id"))
        .and_then(|v| v.as_i64())
        .or(arg_wid);
    let summary = if let Some(act) = clip_action {
        if res.is_error {
            format!("clipboard {act} failed")
        } else if act == "read" {
            let len = res
                .content
                .iter()
                .find_map(|c| match c {
                    DesktopContent::Text(t) => Some(t.chars().count()),
                    _ => None,
                })
                .unwrap_or(0);
            format!("clipboard read ({len} chars)")
        } else {
            format!("clipboard {act}")
        }
    } else {
        summarize_tool_result(&res)
    };
    trace::record_trace(
        tool_name,
        &trace_app,
        trace_wid,
        summary,
        !res.is_error,
        start_t.elapsed().as_millis() as u64,
    );
    res
}

async fn execute_tool_inner(
    tool_name: &str,
    args: Value,
    cfg: DesktopConfig,
    session: Arc<SessionStore>,
    kill_latched: Arc<AtomicBool>,
) -> DesktopToolResult {
    if cfg.read_only && safety::is_mutating_tool(tool_name, &args) {
        return DesktopToolResult::from_error(&DesktopError::perm_denied(format!(
            "[ReadOnlyMode] Mutating tool `{tool_name}` is blocked while WAYSTONE_DESKTOP_READ_ONLY=1."
        )));
    }
    match tool_name {
        "list_displays" => {
            let res = run_desktop_blocking(backend::list_displays).await;
            match res {
                Ok(Ok(layout)) => {
                    let body = serde_json::to_string_pretty(&json!({
                        "coordinate_space": "physical_screen_pixels",
                        "coordinate_note": "All display bounds, work_area, virtual_bounds, and coord_space=\"screen\" coordinates are physical pixels on the virtual desktop (which may include negative x/y on monitors left of or above the primary display), NOT logical DIPs.",
                        "virtual_bounds": layout.virtual_bounds,
                        "displays": layout.displays,
                    }))
                    .unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "capture_screen" => {
            let display = opt_str(&args, "display");
            let max_image_edge = match opt_u64_clamped(&args, "max_image_edge", 256, 4096) {
                Ok(v) => v.map(|n| n as u32).unwrap_or(cfg.default_max_image_edge),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let image_format = match ImageFormat::parse(opt_str(&args, "image_format").as_deref()) {
                Ok(f) => f,
                Err(e) => return DesktopToolResult::from_error(&DesktopError::invalid_args(e.to_string())),
            };
            let max_image_bytes = match opt_u64_clamped(&args, "max_image_bytes", 16_384, 2_000_000) {
                Ok(v) => v.map(|n| n as usize).unwrap_or(DEFAULT_MAX_IMAGE_BYTES),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let (region, region_spec) = match parse_region_arg(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let since_image_hash = opt_str(&args, "since_image_hash");
            let only_if_changed = args
                .get("only_if_changed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let private_app = opt_str(&args, "private_app");
            let params = CaptureScreenParams {
                display,
                max_image_edge,
                image_format,
                max_image_bytes,
                region,
                region_spec,
                since_image_hash,
                only_if_changed,
                private_app,
            };
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::capture_screen(&params, &s2)).await {
                Ok(Ok(cap)) => {
                    let meta_text = serde_json::to_string_pretty(&json!({
                        "display_id": cap.display_id,
                        "unchanged": cap.unchanged,
                        "coordinate_space": "physical_screen_pixels",
                        "coordinate_note": "Bounds and screen coordinates are physical pixels on the virtual desktop (may include negative x/y), NOT logical DIPs.",
                        "bounds": cap.bounds,
                        "scale_factor": cap.scale_factor,
                        "image": cap.image_meta,
                        "displays": cap.displays,
                    }))
                    .unwrap_or_else(|_| "{}".into());
                    let mut content = vec![DesktopContent::Text(meta_text)];
                    if !cap.unchanged && !cap.screenshot_base64.is_empty() {
                        content.push(DesktopContent::Image {
                            data: cap.screenshot_base64,
                            mime_type: cap.image_meta.mime_type,
                        });
                    }
                    DesktopToolResult {
                        content,
                        is_error: false,
                        structured_content: None,
                    }
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "list_apps" => {
            let res = run_desktop_blocking(backend::list_apps).await;
            match res {
                Ok(Ok(apps)) => {
                    let body = serde_json::to_string_pretty(&json!({ "apps": apps }))
                        .unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "list_windows" => {
            let app = match req_str(&args, "app") {
                Ok(a) => a,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let display = opt_str(&args, "display");
            let display_copy = display.clone();
            let app_copy = app.clone();
            let res = run_desktop_blocking(move || backend::list_windows(&app, display.as_deref())).await;
            match res {
                Ok(Ok(windows)) => {
                    let val = if windows.is_empty() {
                        if let Some(d) = display_copy {
                            json!({
                                "windows": windows,
                                "display": d,
                                "note": format!("`{app_copy}` has no visible windows on `{d}`.")
                            })
                        } else {
                            json!({ "windows": windows })
                        }
                    } else {
                        json!({ "windows": windows })
                    };
                    let body = serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "get_app_state" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let include_ax = args.get("include_ax").and_then(|v| v.as_bool()).unwrap_or(true);
            let include_screenshot = args
                .get("include_screenshot")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let include_ocr = args
                .get("include_ocr")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !include_ax && !include_screenshot && !include_ocr {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "At least one of `include_ax`, `include_screenshot`, or `include_ocr` must be true",
                ));
            }
            let text_limit = match parse_text_limit(&args) {
                Ok(t) => t,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let max_tree_nodes = match opt_usize(&args, "max_tree_nodes") {
                Ok(Some(n)) if n >= 1 => n.min(5000),
                Ok(Some(_)) => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`max_tree_nodes` must be >= 1",
                    ))
                }
                Ok(None) => 1200,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let max_tree_depth = match opt_usize(&args, "max_tree_depth") {
                Ok(Some(d)) if d >= 1 => d.min(128),
                Ok(Some(_)) => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`max_tree_depth` must be >= 1",
                    ))
                }
                Ok(None) => 64,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let max_image_edge = match opt_u64_clamped(&args, "max_image_edge", 256, 4096) {
                Ok(v) => v.map(|n| n as u32).unwrap_or(cfg.default_max_image_edge),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let image_format = match ImageFormat::parse(opt_str(&args, "image_format").as_deref()) {
                Ok(f) => f,
                Err(e) => return DesktopToolResult::from_error(&DesktopError::invalid_args(e.to_string())),
            };
            let max_image_bytes = match opt_u64_clamped(&args, "max_image_bytes", 16_384, 2_000_000) {
                Ok(v) => v.map(|n| n as usize).unwrap_or(DEFAULT_MAX_IMAGE_BYTES),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let (region, region_spec) = match parse_region_arg(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };

            let since_tree_hash = match parse_u64_hash(&args, "since_tree_hash") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let since_image_hash = opt_str(&args, "since_image_hash");
            let only_if_changed = args
                .get("only_if_changed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let private_window_only = args
                .get("private_window_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let interactive_only = args
                .get("interactive_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let diff_crop = args
                .get("diff_crop")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let som_overlay = args
                .get("som_overlay")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let diff_only = args
                .get("diff_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let params = GetStateParams {
                app,
                window_id,
                include_ax,
                include_screenshot,
                text_limit,
                max_tree_nodes,
                max_tree_depth,
                max_image_edge,
                image_format,
                max_image_bytes,
                region,
                region_spec,
                since_tree_hash,
                since_image_hash,
                only_if_changed,
                private_window_only,
                interactive_only,
                include_ocr,
                diff_crop,
                som_overlay,
                diff_only,
            };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::get_app_state(&params, &cfg2, &s2)).await {
                Ok(Ok(snap)) => snapshot_to_result(snap, None),
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "query_elements" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let limit = match opt_usize(&args, "limit") {
                Ok(Some(n)) => n.clamp(1, 100),
                Ok(None) => 20,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = QueryParams {
                app,
                window_id,
                text: opt_str(&args, "text"),
                role: opt_str(&args, "role"),
                automation_id: opt_str(&args, "automation_id"),
                exact: args.get("exact").and_then(|v| v.as_bool()).unwrap_or(false),
                limit,
            };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::query_elements(&params, &cfg2, &s2)).await {
                Ok(Ok(res)) => {
                    let wb = res.window_bounds;
                    let matches_json: Vec<Value> = res
                        .matches
                        .into_iter()
                        .map(|m| {
                            let mut val = serde_json::to_value(&m).unwrap_or(Value::Null);
                            if let (Some(obj), Some(b)) = (val.as_object_mut(), m.bounds) {
                                obj.insert(
                                    "bounds".into(),
                                    json!({
                                        "x": (b.x - wb.x).round(),
                                        "y": (b.y - wb.y).round(),
                                        "width": b.width.round(),
                                        "height": b.height.round(),
                                    }),
                                );
                                obj.insert(
                                    "screen_bounds".into(),
                                    json!({
                                        "x": b.x,
                                        "y": b.y,
                                        "width": b.width,
                                        "height": b.height,
                                    }),
                                );
                            }
                            val
                        })
                        .collect();
                    let body = serde_json::to_string_pretty(&json!({
                        "app": res.app_name,
                        "pid": res.pid,
                        "window_id": res.window_id,
                        "coordinate_space": "window_local",
                        "window_bounds": res.window_bounds,
                        "visited_nodes": res.visited_nodes,
                        "truncated": res.truncated,
                        "matches": matches_json,
                    }))
                    .unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "wait_for_state" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let wait_for_text = opt_str(&args, "wait_for_text");
            let wait_for_role = opt_str(&args, "wait_for_role");
            let wait_for_visual_change = args
                .get("wait_for_visual_change")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let absent = args.get("absent").and_then(|v| v.as_bool()).unwrap_or(false);
            let settle_ms = match opt_u64_clamped(&args, "settle_ms", 50, 5000) {
                Ok(v) => v.unwrap_or(150),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let timeout_ms = match opt_u64_clamped(&args, "timeout_ms", 100, 30_000) {
                Ok(v) => v.unwrap_or(5000),
                Err(e) => return DesktopToolResult::from_error(&e),
            };

            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut last_hash: Option<u64> = None;
            let mut initial_image_hash: Option<String> = None;
            let mut visual_changed = false;
            let mut steady_since = Instant::now();
            let has_filter = wait_for_text.is_some() || wait_for_role.is_some();
            let mut target_pid = resolve_cached_pid(&app, window_id, &session);

            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return DesktopToolResult::from_error(&DesktopError::action_failed(format!(
                        "Timed out after {timeout_ms}ms waiting for state in `{app}`"
                    )));
                }
                let pre_events = if cfg.event_settle && !wait_for_visual_change {
                    target_pid.and_then(|pid| {
                        if crate::settle::is_pid_silent(pid) {
                            None
                        } else {
                            crate::settle::current_event_count(pid, true)
                        }
                    })
                } else {
                    None
                };
                let params = GetStateParams {
                    app: app.clone(),
                    window_id,
                    include_ax: !wait_for_visual_change || has_filter,
                    include_screenshot: wait_for_visual_change,
                    text_limit: TextLimit::Default500,
                    max_tree_nodes: 1200,
                    max_tree_depth: 64,
                    max_image_edge: cfg.default_max_image_edge,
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
                };
                let cfg_p = cfg.clone();
                let s2 = Arc::clone(&session);
                let poll_res = tokio::time::timeout(
                    remaining,
                    run_desktop_blocking(move || backend::get_app_state(&params, &cfg_p, &s2)),
                )
                .await;
                let snap = match poll_res {
                    Ok(Ok(Ok(s))) => s,
                    Ok(Ok(Err(e))) => return DesktopToolResult::from_error(&e),
                    Ok(Err(e)) => {
                        return DesktopToolResult::from_error(&DesktopError::action_failed(
                            e.to_string(),
                        ))
                    }
                    Err(_) => {
                        return DesktopToolResult::from_error(&DesktopError::action_failed(format!(
                            "Timed out after {timeout_ms}ms waiting for state in `{app}`"
                        )))
                    }
                };
                if snap.window.pid > 0 {
                    target_pid = Some(snap.window.pid);
                }

                if wait_for_visual_change {
                    if snap.window.is_minimized {
                        return DesktopToolResult::from_error(&DesktopError::state_unavailable(
                            "Target window is minimized; cannot wait for visual change.",
                        ));
                    }
                    if let Some(ref im) = snap.image_meta {
                        if let Some(ref init_h) = initial_image_hash {
                            if &im.image_hash != init_h && !im.image_hash.is_empty() {
                                visual_changed = true;
                            }
                        } else if !im.image_hash.is_empty() {
                            initial_image_hash = Some(im.image_hash.clone());
                        }
                    }
                }

                if has_filter || wait_for_visual_change {
                    let filter_ok = if has_filter {
                        let matched = snap.elements.iter().any(|el| {
                            let role_ok = wait_for_role
                                .as_deref()
                                .map(|r| el.role.eq_ignore_ascii_case(r))
                                .unwrap_or(true);
                            let text_ok = wait_for_text
                                .as_deref()
                                .map(|t| {
                                    let tl = t.to_ascii_lowercase();
                                    el.name.to_ascii_lowercase().contains(&tl)
                                        || el
                                            .value
                                            .as_deref()
                                            .map(|v| v.to_ascii_lowercase().contains(&tl))
                                            .unwrap_or(false)
                                })
                                .unwrap_or(true);
                            role_ok && text_ok
                        });
                        (!absent && matched) || (absent && !matched)
                    } else {
                        true
                    };
                    let visual_ok = !wait_for_visual_change || visual_changed;
                    if filter_ok && visual_ok {
                        return snapshot_to_result(snap, None);
                    }
                } else if last_hash == Some(snap.tree_hash) {
                    if steady_since.elapsed() >= Duration::from_millis(settle_ms) {
                        return snapshot_to_result(snap, None);
                    }
                } else {
                    last_hash = Some(snap.tree_hash);
                    steady_since = Instant::now();
                }

                let rem_after = deadline.saturating_duration_since(Instant::now());
                if rem_after.is_zero() {
                    return DesktopToolResult::from_error(&DesktopError::action_failed(format!(
                        "Timed out after {timeout_ms}ms waiting for state in `{app}`"
                    )));
                }
                if let (Some(pid), Some(since)) = (target_pid, pre_events) {
                    let max_wait = if has_filter {
                        Duration::from_millis(160)
                    } else {
                        let rem_settle = Duration::from_millis(settle_ms)
                            .saturating_sub(steady_since.elapsed());
                        rem_settle.clamp(Duration::from_millis(20), Duration::from_millis(160))
                    };
                    let _ = crate::settle::wait_for_event_or_timeout(
                        pid,
                        since,
                        rem_after.min(max_wait),
                    )
                    .await;
                } else {
                    tokio::time::sleep(rem_after.min(Duration::from_millis(45))).await;
                }
            }
        }
        "click" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let ocr_text = opt_str(&args, "ocr_text");
            let x = match opt_f64(&args, "x") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let y = match opt_f64(&args, "y") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let mode_count = u8::from(element_index.is_some() || element_id.is_some())
                + u8::from(ocr_text.is_some())
                + u8::from(x.is_some() || y.is_some());
            if mode_count > 1 {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide only one target mode: element (`element_id`/`element_index`), `ocr_text`, or coordinates (`x`/`y`).",
                ));
            }
            let coord_space = match CoordSpace::parse(opt_str(&args, "coord_space").as_deref()) {
                Ok(cs) => cs,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let screenshot_id = opt_str(&args, "screenshot_id");
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let click_count = match args.get("click_count").filter(|v| !v.is_null()) {
                None => 1,
                Some(v) => match v.as_u64() {
                    Some(n @ 1..=3) => n as u32,
                    _ => {
                        return DesktopToolResult::from_error(&DesktopError::invalid_args(
                            "`click_count` must be an integer between 1 and 3",
                        ))
                    }
                },
            };
            let mouse_button = opt_str(&args, "mouse_button")
                .unwrap_or_else(|| "left".into())
                .to_ascii_lowercase();
            if !matches!(mouse_button.as_str(), "left" | "right" | "middle") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`mouse_button` must be `left`, `right`, or `middle` (got `{mouse_button}`)"
                )));
            }
            let click_method = opt_str(&args, "click_method")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase();
            if !matches!(
                click_method.as_str(),
                "auto" | "accessibility" | "app_post" | "global"
            ) {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`click_method` must be `auto`, `accessibility`, `app_post`, or `global` (got `{click_method}`)"
                )));
            }
            let modifiers = match parse_modifiers(&args) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let verify_patch = args.get("verify_patch").and_then(|v| v.as_bool());
            let sig = format!(
                "click:{}:{:?}:{:?}:{:?}:{:?}:{}",
                app,
                element_id,
                element_index,
                x.map(|v| v.round() as i64),
                y.map(|v| v.round() as i64),
                mouse_button
            );
            let params = ClickParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                ocr_text,
                x,
                y,
                coord_space,
                screenshot_id,
                click_count,
                mouse_button,
                click_method,
                modifiers,
                confirm,
                verify_patch,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::click(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "hover" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let ocr_text = opt_str(&args, "ocr_text");
            let x = match opt_f64(&args, "x") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let y = match opt_f64(&args, "y") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let mode_count = u8::from(element_index.is_some() || element_id.is_some())
                + u8::from(ocr_text.is_some())
                + u8::from(x.is_some() || y.is_some());
            if mode_count > 1 {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide only one target mode: element (`element_id`/`element_index`), `ocr_text`, or coordinates (`x`/`y`).",
                ));
            }
            if element_index.is_none()
                && element_id.is_none()
                && ocr_text.is_none()
                && (x.is_none() || y.is_none())
            {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide `element_id`/`element_index`, `ocr_text`, or both `x` and `y`",
                ));
            }
            let coord_space = match CoordSpace::parse(opt_str(&args, "coord_space").as_deref()) {
                Ok(cs) => cs,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let screenshot_id = opt_str(&args, "screenshot_id");
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let sig = format!(
                "hover:{}:{:?}:{:?}:{:?}:{:?}",
                app,
                element_id,
                element_index,
                x.map(|v| v.round() as i64),
                y.map(|v| v.round() as i64),
            );
            let dwell_ms = match opt_u64_clamped(&args, "dwell_ms", 0, 5000) {
                Ok(v) => v.unwrap_or(0),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let hover_method = opt_str(&args, "hover_method")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase();
            if !matches!(hover_method.as_str(), "auto" | "app_post" | "global") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`hover_method` must be `auto`, `app_post`, or `global` (got `{hover_method}`)"
                )));
            }
            let params = HoverParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                ocr_text,
                x,
                y,
                coord_space,
                screenshot_id,
                dwell_ms,
                hover_method,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::hover(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "perform_secondary_action" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            if element_index.is_none() && element_id.is_none() {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide `element_id` or `element_index`",
                ));
            }
            let action = match req_str(&args, "action") {
                Ok(a) => a,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let sig = format!(
                "sec:{}:{}:{:?}:{:?}",
                app, action, element_id, element_index
            );
            let params = SecondaryActionParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                action,
                confirm,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || {
                backend::perform_secondary_action(&params, &cfg2, &s2)
            })
            .await
            {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "scroll" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let direction = match req_str(&args, "direction") {
                Ok(d) => d,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let x = match opt_f64(&args, "x") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let y = match opt_f64(&args, "y") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            if (element_index.is_some() || element_id.is_some()) && (x.is_some() || y.is_some()) {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide either an element target (`element_id`/`element_index`) or coordinates (`x`/`y`), not both.",
                ));
            }
            let coord_space = match CoordSpace::parse(opt_str(&args, "coord_space").as_deref()) {
                Ok(cs) => cs,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let screenshot_id = opt_str(&args, "screenshot_id");
            let pages = match opt_f64(&args, "pages") {
                Ok(Some(p)) if p > 0.0 => p,
                Ok(Some(_)) => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`pages` must be greater than 0",
                    ))
                }
                Ok(None) => 1.0,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let sig = format!(
                "scroll:{}:{}:{:?}:{:?}",
                app, direction, element_index, pages
            );
            let params = ScrollParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                x,
                y,
                coord_space,
                screenshot_id,
                direction,
                pages,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::scroll(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "drag" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let from_element_id = opt_str(&args, "from_element_id");
            let from_element_index = match opt_usize(&args, "from_element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let to_element_id = opt_str(&args, "to_element_id");
            let to_element_index = match opt_usize(&args, "to_element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let from_x = match opt_f64(&args, "from_x") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let from_y = match opt_f64(&args, "from_y") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let to_x = match opt_f64(&args, "to_x") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let to_y = match opt_f64(&args, "to_y") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let has_from = from_element_id.is_some()
                || from_element_index.is_some()
                || (from_x.is_some() && from_y.is_some());
            let has_to = to_element_id.is_some()
                || to_element_index.is_some()
                || (to_x.is_some() && to_y.is_some());
            if !has_from || !has_to {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide both source (`from_element_id`/`from_element_index` or `from_x`+`from_y`) and destination (`to_element_id`/`to_element_index` or `to_x`+`to_y`).",
                ));
            }
            let coord_space = match CoordSpace::parse(opt_str(&args, "coord_space").as_deref()) {
                Ok(cs) => cs,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let screenshot_id = opt_str(&args, "screenshot_id");
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let mouse_button = opt_str(&args, "mouse_button")
                .unwrap_or_else(|| "left".into())
                .to_ascii_lowercase();
            if !matches!(mouse_button.as_str(), "left" | "right" | "middle") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`mouse_button` must be `left`, `right`, or `middle` (got `{mouse_button}`)"
                )));
            }
            let modifiers = match parse_modifiers(&args) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let steps = match opt_u64_clamped(&args, "steps", 1, 60) {
                Ok(v) => v.map(|s| s as u32).unwrap_or(12),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let duration_ms = match opt_u64_clamped(&args, "duration_ms", 0, 5000) {
                Ok(v) => v.unwrap_or((steps as u64) * 15),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let sig = format!(
                "drag:{}:{:?}:{:?}:{:?}:{:?}:{}",
                app,
                from_x.map(|v| v.round() as i64),
                from_y.map(|v| v.round() as i64),
                to_x.map(|v| v.round() as i64),
                to_y.map(|v| v.round() as i64),
                mouse_button
            );
            let params = DragParams {
                app: app.clone(),
                window_id,
                from_element_index,
                from_element_id,
                to_element_index,
                to_element_id,
                from_x,
                from_y,
                to_x,
                to_y,
                coord_space,
                screenshot_id,
                mouse_button,
                modifiers,
                steps,
                duration_ms,
                confirm: args.get("confirm").and_then(|v| v.as_bool()).unwrap_or(false),
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::drag(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "type_text" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let Some(text) = args.get("text").and_then(|v| v.as_str()).map(ToString::to_string) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required argument `text`",
                ));
            };
            if text.is_empty() {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "`text` must not be empty; use `set_value` with \"\" to clear a field.",
                ));
            }
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let key_method = opt_str(&args, "key_method")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase();
            if !matches!(key_method.as_str(), "auto" | "global") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`key_method` must be `auto` or `global` (got `{key_method}`)"
                )));
            }
            let input_mode = opt_str(&args, "input_mode")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase();
            if !matches!(input_mode.as_str(), "auto" | "keys" | "paste") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`input_mode` must be `auto`, `keys`, or `paste` (got `{input_mode}`)"
                )));
            }
            let clear_first = args
                .get("clear_first")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let submit = args
                .get("submit")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sig = format!(
                "type:{}:{:016x}:{:?}",
                app,
                crate::model::hash_tree_text(&text),
                element_index
            );
            let params = TypeTextParams {
                app: app.clone(),
                window_id,
                text,
                element_index,
                element_id,
                key_method,
                input_mode,
                clear_first,
                submit,
                confirm,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::type_text(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "press_key" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let key = match req_str(&args, "key") {
                Ok(k) => k,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let key_method = opt_str(&args, "key_method")
                .unwrap_or_else(|| "auto".into())
                .to_ascii_lowercase();
            if !matches!(key_method.as_str(), "auto" | "global") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`key_method` must be `auto` or `global` (got `{key_method}`)"
                )));
            }
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sig = format!("key:{}:{}", app, key);
            let params = PressKeyParams {
                app: app.clone(),
                window_id,
                key,
                key_method,
                confirm,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::press_key(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "set_value" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let element_id = opt_str(&args, "element_id");
            let element_index = match opt_usize(&args, "element_index") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            if element_index.is_none() && element_id.is_none() {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide `element_id` or `element_index`",
                ));
            }
            let Some(value) = args.get("value").and_then(|v| v.as_str()).map(ToString::to_string) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required argument `value`",
                ));
            };
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let confirm = args
                .get("confirm")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let sig = format!(
                "setval:{}:{:?}:{:016x}",
                app,
                element_index,
                crate::model::hash_tree_text(&value)
            );
            let params = SetValueParams {
                app: app.clone(),
                window_id,
                element_index,
                element_id,
                value,
                confirm,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let mut cfg2 = cfg.clone();
            cfg2.skip_post_sleep = return_state == ReturnStateMode::None;
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::set_value(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "focus_window" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let sig = format!("focus:{}:{:?}", app, window_id);
            let params = FocusWindowParams { app: app.clone(), window_id };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::focus_window(&params, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "move_window" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let x = match opt_i32(&args, "x") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let y = match opt_i32(&args, "y") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let width = match opt_i32(&args, "width") {
                Ok(Some(w)) if w > 0 => Some(w.clamp(120, 32_768)),
                Ok(Some(_)) => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`width` must be a positive integer",
                    ))
                }
                Ok(None) => None,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let height = match opt_i32(&args, "height") {
                Ok(Some(h)) if h > 0 => Some(h.clamp(80, 32_768)),
                Ok(Some(_)) => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(
                        "`height` must be a positive integer",
                    ))
                }
                Ok(None) => None,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            if x.is_none() && y.is_none() && width.is_none() && height.is_none() {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Provide at least one of `x`, `y`, `width`, or `height`",
                ));
            }
            let display = opt_str(&args, "display");
            let return_state = match ReturnStateMode::parse(
                opt_str(&args, "return_state").as_deref(),
                cfg.default_return_state,
            ) {
                Ok(m) => m,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let sig = format!("move:{}:{:?}:{:?}", app, x, y);
            let params = MoveWindowParams {
                app: app.clone(),
                window_id,
                x,
                y,
                width,
                height,
                display,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::move_window(&params, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "annotate_screen" => {
            let action_str = opt_str(&args, "action").unwrap_or_else(|| "draw".into());
            let action = match action_str.to_ascii_lowercase().as_str() {
                "draw" => AnnotateAction::Draw,
                "clear" => AnnotateAction::Clear,
                other => {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                        "`action` must be `draw` or `clear` (got `{other}`)"
                    )));
                }
            };
            let duration_ms = match opt_u64_clamped(&args, "duration_ms", 250, 30_000) {
                Ok(v) => v.unwrap_or(4000),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let default_app = opt_str(&args, "app");
            let default_wid = match opt_i64(&args, "window_id") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let mut items = Vec::new();
            if action == AnnotateAction::Draw {
                const MAX_ANNOTATE_ITEMS: usize = 64;
                const MAX_ANNOTATE_COORD: f64 = 100_000.0;
                let raw_items = args
                    .get("items")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| {
                        DesktopError::invalid_args("`items` array is required when action is `draw`")
                    });
                let arr = match raw_items {
                    Ok(a) if !a.is_empty() && a.len() <= MAX_ANNOTATE_ITEMS => a,
                    Ok(a) if a.is_empty() => {
                        return DesktopToolResult::from_error(&DesktopError::invalid_args(
                            "`items` must not be empty when action is `draw`",
                        ));
                    }
                    Ok(a) => {
                        return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                            "`items` must contain at most {MAX_ANNOTATE_ITEMS} entries (got {})",
                            a.len()
                        )));
                    }
                    Err(e) => return DesktopToolResult::from_error(&e),
                };
                for it in arr {
                    let cs = match CoordSpace::parse(opt_str(it, "coord_space").as_deref()) {
                        Ok(c) => c,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let wid = match opt_i64(it, "window_id") {
                        Ok(v) => v,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let el_idx = match opt_usize(it, "element_index") {
                        Ok(v) => v,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let x = match opt_f64(it, "x") {
                        Ok(Some(v)) if v.abs() > MAX_ANNOTATE_COORD => {
                            return DesktopToolResult::from_error(&DesktopError::invalid_args(
                                format!("`x` ({v}) exceeds allowed coordinate range (-{MAX_ANNOTATE_COORD}..={MAX_ANNOTATE_COORD})"),
                            ))
                        }
                        Ok(v) => v,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let y = match opt_f64(it, "y") {
                        Ok(Some(v)) if v.abs() > MAX_ANNOTATE_COORD => {
                            return DesktopToolResult::from_error(&DesktopError::invalid_args(
                                format!("`y` ({v}) exceeds allowed coordinate range (-{MAX_ANNOTATE_COORD}..={MAX_ANNOTATE_COORD})"),
                            ))
                        }
                        Ok(v) => v,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let width = match opt_f64(it, "width") {
                        Ok(Some(v)) if !(0.0..=MAX_ANNOTATE_COORD).contains(&v) => {
                            return DesktopToolResult::from_error(&DesktopError::invalid_args(
                                format!("`width` ({v}) must be between 0 and {MAX_ANNOTATE_COORD}"),
                            ))
                        }
                        Ok(v) => v,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let height = match opt_f64(it, "height") {
                        Ok(Some(v)) if !(0.0..=MAX_ANNOTATE_COORD).contains(&v) => {
                            return DesktopToolResult::from_error(&DesktopError::invalid_args(
                                format!("`height` ({v}) must be between 0 and {MAX_ANNOTATE_COORD}"),
                            ))
                        }
                        Ok(v) => v,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let to_x = match opt_f64(it, "to_x") {
                        Ok(Some(v)) if v.abs() > MAX_ANNOTATE_COORD => {
                            return DesktopToolResult::from_error(&DesktopError::invalid_args(
                                format!("`to_x` ({v}) exceeds allowed coordinate range (-{MAX_ANNOTATE_COORD}..={MAX_ANNOTATE_COORD})"),
                            ))
                        }
                        Ok(v) => v,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let to_y = match opt_f64(it, "to_y") {
                        Ok(Some(v)) if v.abs() > MAX_ANNOTATE_COORD => {
                            return DesktopToolResult::from_error(&DesktopError::invalid_args(
                                format!("`to_y` ({v}) exceeds allowed coordinate range (-{MAX_ANNOTATE_COORD}..={MAX_ANNOTATE_COORD})"),
                            ))
                        }
                        Ok(v) => v,
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    let step = match opt_u64_clamped(it, "step", 1, u32::MAX as u64) {
                        Ok(v) => v.map(|n| n as u32),
                        Err(e) => return DesktopToolResult::from_error(&e),
                    };
                    items.push(AnnotationItem {
                        app: opt_str(it, "app").or_else(|| default_app.clone()),
                        window_id: wid.or(default_wid),
                        element_index: el_idx,
                        element_id: opt_str(it, "element_id"),
                        shape: AnnotationShape::parse(opt_str(it, "shape").as_deref()),
                        label: opt_str(it, "label"),
                        color: opt_str(it, "color"),
                        step,
                        x,
                        y,
                        width,
                        height,
                        to_x,
                        to_y,
                        coord_space: cs,
                        screenshot_id: opt_str(it, "screenshot_id"),
                    });
                }
            }
            let params = AnnotateParams {
                action,
                items,
                duration_ms,
            };
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::annotate_screen(&params, &s2)).await {
                Ok(Ok(msg)) => DesktopToolResult {
                    content: vec![DesktopContent::Text(msg)],
                    is_error: false,
                    structured_content: None,
                },
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "clipboard" => {
            let action = match req_str(&args, "action") {
                Ok(a) => a.to_ascii_lowercase(),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            if !matches!(action.as_str(), "read" | "write" | "clear") {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "`action` must be read, write, or clear (got `{action}`)"
                )));
            }
            let text = args.get("text").and_then(|v| v.as_str()).map(ToString::to_string);
            if action == "write" && text.as_ref().is_none_or(|t| t.len() > 262_144) {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "`text` is required for clipboard write and must be <= 256 KiB",
                ));
            }
            let params = ClipboardParams { action: action.clone(), text };
            let cfg2 = cfg.clone();
            match run_desktop_blocking(move || backend::clipboard_op(&params, &cfg2)).await {
                Ok(Ok(out)) => DesktopToolResult::ok_text(out),
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "manage_window" => {
            let (app, window_id) = match req_app_or_window(&args) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let action = match req_str(&args, "action") {
                Ok(a) => a.to_ascii_lowercase(),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            if !matches!(
                action.as_str(),
                "minimize" | "maximize" | "restore" | "close" | "snap_left" | "snap_right" | "center"
            ) {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "Unsupported manage_window action `{action}`"
                )));
            }
            let confirm = args.get("confirm").and_then(|v| v.as_bool()).unwrap_or(false);
            let return_state = if action == "close" {
                ReturnStateMode::None
            } else {
                match ReturnStateMode::parse(
                    opt_str(&args, "return_state").as_deref(),
                    cfg.default_return_state,
                ) {
                    Ok(m) => m,
                    Err(e) => return DesktopToolResult::from_error(&e),
                }
            };
            let sig = format!("manage:{}:{}:{:?}", action, app, window_id);
            let params = ManageWindowParams {
                app: app.clone(),
                window_id,
                action,
                confirm,
            };
            let baseline = capture_action_baseline(&app, window_id, return_state, &cfg, &session);
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::manage_window(&params, &cfg2, &s2)).await {
                Ok(Ok(receipt)) => finish_action(app, sig, receipt, return_state, cfg, session, baseline).await,
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "get_action_log" => {
            let limit = match opt_u64_clamped(&args, "limit", 1, 200) {
                Ok(v) => v.map(|n| n as usize).unwrap_or(50),
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let entries = trace::recent_traces(limit);
            let body = serde_json::to_string(&json!({ "entries": entries }))
                .unwrap_or_else(|_| "{\"entries\":[]}".into());
            DesktopToolResult::ok_text(body)
        }
        "reset_kill_switch" => {
            kill_latched.store(false, Ordering::Release);
            DesktopToolResult::ok_text("Kill switch reset.")
        }
        "element_at_point" => {
            let app = opt_str(&args, "app");
            let window_id = match opt_i64(&args, "window_id") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let (Some(x), Some(y)) = (
                match opt_f64(&args, "x") {
                    Ok(v) => v,
                    Err(e) => return DesktopToolResult::from_error(&e),
                },
                match opt_f64(&args, "y") {
                    Ok(v) => v,
                    Err(e) => return DesktopToolResult::from_error(&e),
                },
            ) else {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(
                    "Missing required numeric coordinates `x` and `y`",
                ));
            };
            let default_cs = if app.is_some() || window_id.is_some() {
                "window"
            } else {
                "screen"
            };
            let coord_space = match CoordSpace::parse(
                opt_str(&args, "coord_space").as_deref().or(Some(default_cs)),
            ) {
                Ok(cs) => cs,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let screenshot_id = opt_str(&args, "screenshot_id");
            let params = ElementAtPointParams {
                app,
                window_id,
                x,
                y,
                coord_space,
                screenshot_id,
            };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::element_at_point(&params, &cfg2, &s2)).await {
                Ok(Ok(hit)) => {
                    let body = serde_json::to_string_pretty(&hit).unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "get_focused_element" => {
            let app = opt_str(&args, "app");
            let window_id = match opt_i64(&args, "window_id") {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let params = FocusedElementParams { app, window_id };
            let cfg2 = cfg.clone();
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::get_focused_element(&params, &cfg2, &s2))
                .await
            {
                Ok(Ok(res)) => {
                    let body = serde_json::to_string_pretty(&res).unwrap_or_else(|_| "{}".into());
                    DesktopToolResult::ok_text(body)
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        "batch_actions" => execute_batch_actions(args, cfg, session, kill_latched).await,
        other => DesktopToolResult::from_error(&DesktopError::not_supported(format!("Unknown Desktop Pilot tool `{other}`"))),
    }
}
