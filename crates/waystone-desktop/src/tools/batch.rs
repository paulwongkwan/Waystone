use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use crate::backend::{self, DesktopConfig, GetStateParams};
use crate::image_enc::{ImageFormat, DEFAULT_MAX_IMAGE_BYTES};
use crate::model::{DesktopContent, DesktopError, DesktopToolResult, TextLimit};
use crate::session::SessionStore;
use super::handlers::{attach_settle_meta, resolve_cached_pid, snapshot_to_result};
use super::parse::*;
use super::worker::run_desktop_blocking;
use crate::tools::execute_tool;

fn parse_wait_ms(step: &Value, step_idx: usize) -> Result<u64, DesktopError> {
    let raw = step
        .get("ms")
        .filter(|v| !v.is_null())
        .or_else(|| step.get("args").and_then(|a| a.get("ms")).filter(|v| !v.is_null()));
    let Some(v) = raw else {
        return Ok(200);
    };
    if let Some(n) = v.as_i64() {
        if n < 0 {
            return Err(DesktopError::invalid_args(format!(
                "Step {} (`wait`) `ms` must be >= 0 (got {n})",
                step_idx + 1
            )));
        }
        return Ok((n as u64).clamp(10, 10_000));
    }
    if let Some(n) = v.as_u64() {
        return Ok(n.clamp(10, 10_000));
    }
    Err(DesktopError::invalid_args(format!(
        "Step {} (`wait`) `ms` must be a non-negative integer",
        step_idx + 1
    )))
}

pub(super) async fn execute_batch_actions(
    args: Value,
    cfg: DesktopConfig,
    session: Arc<SessionStore>,
    kill_latched: Arc<AtomicBool>,
) -> DesktopToolResult {
    let default_app = opt_str(&args, "app");
    let default_wid = match opt_i64(&args, "window_id") {
        Ok(v) => v,
        Err(e) => return DesktopToolResult::from_error(&e),
    };
    let include_state_after = args
        .get("include_state_after")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let include_screenshot_after = args
        .get("include_screenshot_after")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let Some(steps) = args.get("steps").and_then(|v| v.as_array()) else {
        return DesktopToolResult::from_error(&DesktopError::invalid_args(
            "Missing required `steps` array",
        ));
    };
    if steps.is_empty() || steps.len() > 32 {
        return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
            "`steps` must contain 1..=32 entries (got {})",
            steps.len()
        )));
    }
    const ALLOWED: &[&str] = &[
        "click",
        "hover",
        "type_text",
        "press_key",
        "scroll",
        "drag",
        "perform_secondary_action",
        "set_value",
        "focus_window",
        "move_window",
        "wait",
        "wait_for_state",
    ];
    for (idx, step) in steps.iter().enumerate() {
        let tool = step.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        if !ALLOWED.contains(&tool) {
            return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                "Step {}: unsupported batch tool `{tool}`",
                idx + 1
            )));
        }
        if tool == "wait" {
            if let Err(e) = parse_wait_ms(step, idx) {
                return DesktopToolResult::from_error(&e);
            }
        } else if let Some(a) = step.get("args").filter(|v| !v.is_null()) {
            if !a.is_object() {
                return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                    "Step {} (`{tool}`) `args` must be an object when provided",
                    idx + 1
                )));
            }
        }
    }

    #[cfg(target_os = "windows")]
    let mut monitor = backend::windows::ScopedInputMonitor::start_with_kill_latch(Some(
        Arc::clone(&kill_latched),
    ));
    let mut completed_steps = 0usize;
    let mut skipped_optional_steps: Vec<Value> = Vec::new();
    let mut last_app = default_app.clone().unwrap_or_default();
    let mut last_wid = default_wid;
    let mut last_step_baseline: Option<crate::settle::EventBaseline> = None;

    for (idx, step) in steps.iter().enumerate() {
        #[cfg(target_os = "windows")]
        if let Some(m) = monitor.as_mut() {
            if let Err(e) = m.check_user_takeover() {
                return DesktopToolResult {
                    content: vec![DesktopContent::Text(format!(
                        "Batch aborted at step {} (completed_steps={completed_steps}): {}",
                        idx + 1,
                        e.message
                    ))],
                    is_error: true,
                    structured_content: Some(json!({
                        "code": format!("{:?}", e.code),
                        "completed_steps": completed_steps,
                        "failed_step": idx + 1,
                    })),
                };
            }
        }
        if kill_latched.load(Ordering::Acquire) {
            return DesktopToolResult {
                content: vec![DesktopContent::Text(format!(
                    "Batch aborted at step {} (completed_steps={completed_steps}): Emergency stop kill switch is latched.",
                    idx + 1,
                ))],
                is_error: true,
                structured_content: Some(json!({
                    "code": "PERM_DENIED",
                    "completed_steps": completed_steps,
                    "failed_step": idx + 1,
                })),
            };
        }
        let tool = step.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        if tool == "wait" {
            let wait_wid = step
                .get("args")
                .and_then(|a| a.get("window_id"))
                .and_then(|v| v.as_i64())
                .or(default_wid);
            if let Some(wid) = wait_wid {
                let app_chk = step
                    .get("args")
                    .and_then(|a| a.get("app"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .or_else(|| default_app.clone())
                    .unwrap_or_default();
                match run_desktop_blocking(move || backend::check_window_alive(&app_chk, wid)).await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return DesktopToolResult::from_error(&e),
                    Err(e) => {
                        return DesktopToolResult::from_error(&DesktopError::action_failed(e))
                    }
                }
            }
            let ms = match parse_wait_ms(step, idx) {
                Ok(v) => v,
                Err(e) => return DesktopToolResult::from_error(&e),
            };
            let wait_deadline = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < wait_deadline {
                #[cfg(target_os = "windows")]
                if let Some(m) = monitor.as_mut() {
                    if let Err(e) = m.check_user_takeover() {
                        return DesktopToolResult {
                            content: vec![DesktopContent::Text(format!(
                                "Batch aborted during wait at step {} (completed_steps={completed_steps}): {}",
                                idx + 1,
                                e.message
                            ))],
                            is_error: true,
                            structured_content: Some(json!({
                                "code": format!("{:?}", e.code),
                                "completed_steps": completed_steps,
                                "failed_step": idx + 1,
                            })),
                        };
                    }
                }
                if kill_latched.load(Ordering::Acquire) {
                    return DesktopToolResult {
                        content: vec![DesktopContent::Text(format!(
                            "Batch aborted during wait at step {} (completed_steps={completed_steps}): Emergency stop kill switch is latched.",
                            idx + 1,
                        ))],
                        is_error: true,
                        structured_content: Some(json!({
                            "code": "PERM_DENIED",
                            "completed_steps": completed_steps,
                            "failed_step": idx + 1,
                        })),
                    };
                }
                let rem = wait_deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                tokio::time::sleep(rem.min(Duration::from_millis(50))).await;
            }
            completed_steps += 1;
            last_step_baseline = None;
            continue;
        }
        let optional_step = step
            .get("optional")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut step_args = step
            .get("args")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!({}));
        if let Some(obj) = step_args.as_object_mut() {
            if !obj.contains_key("app") {
                if let Some(ref a) = default_app {
                    obj.insert("app".into(), json!(a));
                }
            }
            if !obj.contains_key("window_id") {
                if let Some(w) = default_wid {
                    obj.insert("window_id".into(), json!(w));
                }
            }
            if tool != "wait_for_state" {
                obj.insert("return_state".into(), json!("none"));
            }
            if let Some(a) = obj.get("app").and_then(|v| v.as_str()) {
                last_app = a.to_string();
            }
            if let Some(w) = obj.get("window_id").and_then(|v| v.as_i64()) {
                last_wid = Some(w);
            }
        }
        let step_baseline = if cfg.event_settle && tool != "wait_for_state" {
            resolve_cached_pid(&last_app, last_wid, &session)
                .and_then(|pid| crate::settle::snapshot_baseline(pid, true))
        } else {
            None
        };
        let mut step_cfg = cfg.clone();
        step_cfg.skip_post_sleep = true;
        step_cfg.kill_latched = Some(Arc::clone(&kill_latched));
        let res = Box::pin(execute_tool(
            tool,
            step_args,
            step_cfg,
            Arc::clone(&session),
            Arc::clone(&kill_latched),
        ))
        .await;
        if res.is_error {
            let msg = res
                .content
                .iter()
                .filter_map(|c| match c {
                    DesktopContent::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            if optional_step && !kill_latched.load(Ordering::Acquire) {
                skipped_optional_steps.push(json!({
                    "step": idx + 1,
                    "tool": tool,
                    "error": msg,
                }));
                continue;
            }
            return DesktopToolResult {
                content: vec![DesktopContent::Text(format!(
                    "Batch failed at step {} (`{tool}`, completed_steps={completed_steps}): {msg}",
                    idx + 1
                ))],
                is_error: true,
                structured_content: Some(json!({
                    "completed_steps": completed_steps,
                    "failed_step": idx + 1,
                    "failed_tool": tool,
                    "skipped_optional_steps": skipped_optional_steps,
                })),
            };
        }
        if let Some(sc) = res.structured_content.as_ref() {
            if let Some(wid) = sc.get("window_id").and_then(|v| v.as_i64()) {
                if wid > 0 {
                    last_wid = Some(wid);
                }
            }
        }
        completed_steps += 1;
        let next_is_action = steps
            .get(idx + 1)
            .and_then(|s| s.get("tool"))
            .and_then(|v| v.as_str())
            .is_some_and(|t| !matches!(t, "wait" | "wait_for_state"));
        if next_is_action {
            if let Some(b) = step_baseline {
                let _ = crate::settle::wait_settle_async(b, Duration::from_millis(220)).await;
            }
            last_step_baseline = None;
        } else {
            last_step_baseline = step_baseline;
        }
    }
    #[cfg(target_os = "windows")]
    drop(monitor);

    if !include_state_after || (last_app.is_empty() && last_wid.is_none()) {
        let skipped_note = if skipped_optional_steps.is_empty() {
            String::new()
        } else {
            format!(" ({} optional step(s) skipped)", skipped_optional_steps.len())
        };
        return DesktopToolResult {
            content: vec![DesktopContent::Text(format!(
                "Completed {completed_steps} batch step(s){skipped_note}."
            ))],
            is_error: false,
            structured_content: Some(json!({
                "completed_steps": completed_steps,
                "skipped_optional_steps": skipped_optional_steps,
                "window_id": last_wid,
            })),
        };
    }
    let final_settle_outcome = if let Some(b) = last_step_baseline {
        let out = crate::settle::wait_settle_async(b, Duration::from_millis(450)).await;
        if out.reason == crate::settle::Reason::Fallback {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        Some(out)
    } else {
        tokio::time::sleep(Duration::from_millis(40)).await;
        None
    };
    let state_params = GetStateParams {
        app: last_app,
        window_id: last_wid,
        include_ax: true,
        include_screenshot: include_screenshot_after,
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
    let cfg2 = cfg.clone();
    let s2 = Arc::clone(&session);
    match run_desktop_blocking(move || backend::get_app_state(&state_params, &cfg2, &s2)).await {
        Ok(Ok(snap)) => {
            let mut out = snapshot_to_result(snap, None);
            if let Some(DesktopContent::Text(ref mut t)) = out.content.first_mut() {
                *t = format!("Completed {completed_steps} batch step(s).\n\n{t}");
            }
            attach_settle_meta(&mut out, final_settle_outcome.as_ref());
            out
        }
        Ok(Err(e)) => DesktopToolResult::from_error(&e),
        Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
    }
}
