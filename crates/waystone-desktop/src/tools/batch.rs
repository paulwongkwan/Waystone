use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use crate::backend::{self, DesktopConfig, GetStateParams};
use crate::image_enc::{ImageFormat, DEFAULT_MAX_IMAGE_BYTES};
use crate::model::{DesktopContent, DesktopError, DesktopToolResult, TextLimit};
use crate::session::SessionStore;
use super::handlers::snapshot_to_result;
use super::parse::*;
use super::worker::run_desktop_blocking;
use crate::tools::execute_tool;
pub(super) async fn execute_batch_actions(args: Value, cfg: DesktopConfig, session: Arc<SessionStore>) -> DesktopToolResult {
    match "batch_actions" {
        "batch_actions" => {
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
            ];
            for (idx, step) in steps.iter().enumerate() {
                let tool = step.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                if !ALLOWED.contains(&tool) {
                    return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                        "Step {}: unsupported batch tool `{tool}`",
                        idx + 1
                    )));
                }
                if tool != "wait" {
                    if let Some(a) = step.get("args").filter(|v| !v.is_null()) {
                        if !a.is_object() {
                            return DesktopToolResult::from_error(&DesktopError::invalid_args(format!(
                                "Step {} (`{tool}`) `args` must be an object when provided",
                                idx + 1
                            )));
                        }
                    }
                }
            }

            #[cfg(target_os = "windows")]
            let mut monitor = backend::windows::ScopedInputMonitor::start();
            let mut completed_steps = 0usize;
            let mut last_app = default_app.clone().unwrap_or_default();
            let mut last_wid = default_wid;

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
                let tool = step.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                if tool == "wait" {
                    let wait_wid = step
                        .get("args")
                        .and_then(|a| a.get("window_id"))
                        .and_then(|v| v.as_i64())
                        .or(default_wid);
                    if let Some(wid) = wait_wid {
                        let check_params = GetStateParams {
                            app: default_app.clone().unwrap_or_default(),
                            window_id: Some(wid),
                            include_ax: true,
                            include_screenshot: false,
                            text_limit: TextLimit::Default500,
                            max_tree_nodes: 1,
                            max_tree_depth: 1,
                            max_image_edge: cfg.default_max_image_edge,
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
                        };
                        let s_chk = Arc::clone(&session);
                        match run_desktop_blocking(move || backend::get_app_state(&check_params, &s_chk)).await {
                            Ok(Ok(_)) => {}
                            Ok(Err(e)) => return DesktopToolResult::from_error(&e),
                            Err(e) => return DesktopToolResult::from_error(&DesktopError::action_failed(e)),
                        }
                    }
                    let ms = step
                        .get("ms")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(200)
                        .clamp(10, 10_000);
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    completed_steps += 1;
                    continue;
                }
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
                    obj.insert("return_state".into(), json!("none"));
                    if let Some(a) = obj.get("app").and_then(|v| v.as_str()) {
                        last_app = a.to_string();
                    }
                    if let Some(w) = obj.get("window_id").and_then(|v| v.as_i64()) {
                        last_wid = Some(w);
                    }
                }
                let mut step_cfg = cfg.clone();
                step_cfg.skip_post_sleep = true;
                let res = Box::pin(execute_tool(
                    tool,
                    step_args,
                    step_cfg,
                    Arc::clone(&session),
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
            }
            #[cfg(target_os = "windows")]
            drop(monitor);

            if !include_state_after || (last_app.is_empty() && last_wid.is_none()) {
                return DesktopToolResult {
                    content: vec![DesktopContent::Text(format!(
                        "Completed {completed_steps} batch step(s)."
                    ))],
                    is_error: false,
                    structured_content: Some(json!({
                        "completed_steps": completed_steps,
                        "window_id": last_wid,
                    })),
                };
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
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
                since_tree_hash: None,
                since_image_hash: None,
                only_if_changed: false,
                private_window_only: false,
                interactive_only: false,
                include_ocr: false,
                diff_crop: false,
            };
            let s2 = Arc::clone(&session);
            match run_desktop_blocking(move || backend::get_app_state(&state_params, &s2)).await {
                Ok(Ok(snap)) => {
                    let mut out = snapshot_to_result(snap, None);
                    if let Some(DesktopContent::Text(ref mut t)) = out.content.first_mut() {
                        *t = format!("Completed {completed_steps} batch step(s).\n\n{t}");
                    }
                    out
                }
                Ok(Err(e)) => DesktopToolResult::from_error(&e),
                Err(e) => DesktopToolResult::from_error(&DesktopError::action_failed(e.to_string())),
            }
        }
        _ => unreachable!()
    }
}
