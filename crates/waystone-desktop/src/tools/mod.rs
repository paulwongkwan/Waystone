mod batch;
mod handlers;
mod parse;
mod schema;
pub mod trace;
mod worker;
pub use handlers::execute_tool;
pub use schema::{all_tool_definitions, is_tool_supported_on_current_os, tool_definitions};
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::worker::run_desktop_blocking;
    use crate::{DesktopConfig, SessionStore};
    #[cfg(target_os = "windows")]
    use crate::DesktopContent;
    use serde_json::json;
    #[cfg(target_os = "windows")]
    use serde_json::Value;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    async fn exec(
        tool_name: &str,
        args: serde_json::Value,
        cfg: DesktopConfig,
        session: Arc<SessionStore>,
    ) -> crate::DesktopToolResult {
        execute_tool(tool_name, args, cfg, session, Arc::new(AtomicBool::new(false))).await
    }

    #[test]
    fn all_19_tools_have_strict_object_schemas_and_global_default_on() {
        let defs = all_tool_definitions();
        assert_eq!(defs.len(), 25);
        for d in defs {
            assert_eq!(d.input_schema["type"], "object");
            assert_eq!(d.input_schema["additionalProperties"], false);
            assert!(!d.description.trim().is_empty());
        }
        let os_defs = tool_definitions();
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        assert_eq!(os_defs.len(), 25);

        let default_cfg = DesktopConfig::from_env_map(&std::collections::BTreeMap::new());
        assert!(default_cfg.allow_global_input);
        assert!(!default_cfg.safety_gate);
        let mut disabled_map = std::collections::BTreeMap::new();
        disabled_map.insert("WAYSTONE_DESKTOP_ALLOW_GLOBAL_INPUT".into(), "0".into());
        disabled_map.insert("WAYSTONE_DESKTOP_SAFETY_GATE".into(), "1".into());
        let disabled_cfg = DesktopConfig::from_env_map(&disabled_map);
        assert!(!disabled_cfg.allow_global_input);
        assert!(disabled_cfg.safety_gate);
    }

    #[tokio::test]
    async fn batch_actions_validation_and_annotate_clear_work() {
        let svc_session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();

        let empty_batch = exec(
            "batch_actions",
            json!({"app": "Notepad", "steps": []}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(empty_batch.is_error);
        assert_eq!(empty_batch.structured_content.unwrap()["code"], "INVALID_ARGS");

        let bad_tool = exec(
            "batch_actions",
            json!({"app": "Notepad", "steps": [{"tool": "capture_screen", "args": {}}]}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(bad_tool.is_error);
        assert_eq!(bad_tool.structured_content.unwrap()["code"], "INVALID_ARGS");

        let wait_only = exec(
            "batch_actions",
            json!({"steps": [{"tool": "wait", "ms": 15}], "include_state_after": false}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(!wait_only.is_error);
        assert_eq!(wait_only.structured_content.unwrap()["completed_steps"], 1);

        let clear_res = exec(
            "annotate_screen",
            json!({"action": "clear"}),
            cfg,
            svc_session,
        )
        .await;
        assert!(!clear_res.is_error);
    }

    #[tokio::test]
    async fn rejects_invalid_args_and_both_observation_flags_false() {
        let svc_session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();

        let r1 = exec(
            "get_app_state",
            json!({"app": "Notepad", "include_ax": false, "include_screenshot": false}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r1.is_error);
        assert_eq!(r1.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r2 = exec(
            "click",
            json!({"app": "NonExistentAppXYZ123", "x": 10, "y": 10, "click_method": "global"}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r2.is_error);

        let r3 = exec(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10, "click_count": 4}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r3.is_error);
        assert_eq!(r3.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r4 = exec(
            "type_text",
            json!({"app": "Notepad", "text": ""}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r4.is_error);
        assert_eq!(r4.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r5 = exec(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10, "coord_space": "bogus"}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r5.is_error);
        assert_eq!(r5.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r6 = exec(
            "click",
            json!({"app": "Notepad", "element_index": 1, "x": 10, "y": 10}),
            cfg,
            svc_session,
        )
        .await;
        assert!(r6.is_error);
        assert_eq!(r6.structured_content.unwrap()["code"], "INVALID_ARGS");

        let get_def = all_tool_definitions()
            .into_iter()
            .find(|d| d.name == "get_app_state")
            .unwrap();
        assert_eq!(get_def.input_schema["properties"]["include_screenshot"]["default"], false);

        for action_tool in [
            "click",
            "perform_secondary_action",
            "scroll",
            "drag",
            "type_text",
            "press_key",
            "set_value",
        ] {
            let def = all_tool_definitions()
                .into_iter()
                .find(|d| d.name == action_tool)
                .unwrap();
            assert!(
                def.input_schema["properties"].get("window_id").is_some(),
                "{action_tool} missing window_id"
            );
        }
        for coord_tool in ["click", "scroll", "drag"] {
            let def = all_tool_definitions()
                .into_iter()
                .find(|d| d.name == coord_tool)
                .unwrap();
            assert!(
                def.input_schema["properties"].get("screenshot_id").is_some(),
                "{coord_tool} missing screenshot_id"
            );
        }

        let pk_def = all_tool_definitions()
            .into_iter()
            .find(|d| d.name == "press_key")
            .unwrap();
        assert!(pk_def.description.contains("WM_KEYDOWN/WM_KEYUP"));
        assert!(pk_def.description.contains("SendInput"));

        let r7 = exec(
            "scroll",
            json!({"app": "Notepad", "direction": "down", "x": 10, "y": 10, "pages": 0}),
            DesktopConfig::default(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(r7.is_error);
        assert_eq!(r7.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r8 = exec(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10, "mouse_button": "side"}),
            DesktopConfig::default(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(r8.is_error);
        assert_eq!(r8.structured_content.unwrap()["code"], "INVALID_ARGS");
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn live_windows_list_apps_smoke_is_safe_and_non_destructive() {
        let svc_session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();
        let res = exec("list_apps", json!({}), cfg, svc_session).await;
        assert!(!res.is_error);
        let DesktopContent::Text(ref txt) = res.content[0] else {
            panic!("Expected text output");
        };
        let parsed: Value = serde_json::from_str(txt).unwrap();
        assert!(parsed.get("apps").and_then(|v| v.as_array()).is_some());

        let svc_session2 = Arc::new(SessionStore::new());
        let d_res = exec("list_displays", json!({}), DesktopConfig::default(), svc_session2).await;
        assert!(!d_res.is_error);
        let DesktopContent::Text(ref d_txt) = d_res.content[0] else {
            panic!("Expected text output");
        };
        let d_parsed: Value = serde_json::from_str(d_txt).unwrap();
        assert_eq!(d_parsed["coordinate_space"], "physical_screen_pixels");
        assert!(d_parsed["coordinate_note"].as_str().unwrap().contains("negative"));
        assert!(!d_parsed["displays"].as_array().unwrap().is_empty());
        assert!(d_parsed["virtual_bounds"]["width"].as_f64().unwrap() > 0.0);

        let cap_res = exec(
            "capture_screen",
            json!({"display": "primary", "max_image_edge": 512}),
            DesktopConfig::default(),
            Arc::new(SessionStore::new()),
        )
        .await;
        if cap_res.is_error {
            assert_eq!(
                cap_res.structured_content.as_ref().and_then(|v| v["code"].as_str()),
                Some("STATE_UNAVAILABLE")
            );
        } else {
            assert_eq!(cap_res.content.len(), 2);
        }
    }

    #[tokio::test]
    async fn get_app_state_exposes_interactive_only_and_worker_reuses_thread() {
        let defs = all_tool_definitions();
        let get_state = defs.iter().find(|d| d.name == "get_app_state").unwrap();
        assert!(get_state.input_schema["properties"].get("interactive_only").is_some());

        let t1 = run_desktop_blocking(|| std::thread::current().id()).await.unwrap();
        let t2 = run_desktop_blocking(|| std::thread::current().id()).await.unwrap();
        assert_eq!(t1, t2);
    }

    #[tokio::test]
    async fn return_state_defaults_to_none_and_execute_tool_traces_outcomes() {
        let default_cfg = DesktopConfig::from_env_map(&std::collections::BTreeMap::new());
        assert_eq!(
            default_cfg.default_return_state,
            crate::model::ReturnStateMode::None
        );
        let mut ax_map = std::collections::BTreeMap::new();
        ax_map.insert("WAYSTONE_DESKTOP_DEFAULT_RETURN_STATE".into(), "ax".into());
        let ax_cfg = DesktopConfig::from_env_map(&ax_map);
        assert_eq!(
            ax_cfg.default_return_state,
            crate::model::ReturnStateMode::Ax
        );

        let defs = all_tool_definitions();
        for tool in [
            "click",
            "hover",
            "perform_secondary_action",
            "scroll",
            "drag",
            "type_text",
            "press_key",
            "set_value",
            "focus_window",
            "move_window",
            "manage_window",
        ] {
            let def = defs.iter().find(|d| d.name == tool).unwrap();
            assert_eq!(
                def.input_schema["properties"]["return_state"]["default"],
                "none",
                "{tool} should default return_state to none"
            );
        }

        let marker = "TraceCheckApp999";
        let _ = exec(
            "click",
            json!({"app": marker, "x": 1, "y": 1}),
            default_cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        let traces = trace::recent_traces(20);
        assert!(traces
            .iter()
            .any(|t| t.tool == "click" && t.app == marker && !t.ok));

        let _ = exec(
            "get_action_log",
            json!({"limit": 10}),
            default_cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        let after = trace::recent_traces(200);
        assert!(
            !after.iter().any(|t| t.tool == "get_action_log"),
            "get_action_log must not pollute ACTION_TRACE"
        );

        // H5c: move_window allows x: 0 and negative coords (fails later on unknown app, not InvalidArgs)
        let mv_zero = exec(
            "move_window",
            json!({"app": "NonExistentAppMoveTest", "x": 0, "y": -82}),
            default_cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(mv_zero.is_error);
        let mv_code = mv_zero
            .structured_content
            .as_ref()
            .and_then(|s| s["code"].as_str());
        assert_ne!(mv_code, Some("INVALID_ARGS"));

        // L7: batch_actions allows omitting `args` on steps
        let no_args_batch = exec(
            "batch_actions",
            json!({"steps": [{"tool": "focus_window"}]}),
            default_cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(no_args_batch.is_error);
        let no_args_msg = match &no_args_batch.content[0] {
            crate::DesktopContent::Text(t) => t.as_str(),
            _ => "",
        };
        assert!(!no_args_msg.contains("requires an `args` object"));

        // L8: capture_screen rejects negative region x/y explicitly
        let neg_reg = exec(
            "capture_screen",
            json!({"region": {"x": -10, "y": 0, "width": 100, "height": 100}}),
            default_cfg,
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(neg_reg.is_error);
        let neg_txt = match &neg_reg.content[0] {
            crate::DesktopContent::Text(t) => t.as_str(),
            _ => "",
        };
        assert!(neg_txt.contains(">= 0"));
    }

    #[test]
    fn parse_u64_hash_prefers_hex_for_0x_and_16_char_hashes() {
        assert_eq!(
            parse::parse_u64_hash(&json!({"h": "0x1234567890123456"}), "h").unwrap(),
            Some(0x1234_5678_9012_3456)
        );
        assert_eq!(
            parse::parse_u64_hash(&json!({"h": "0X0000000000000010"}), "h").unwrap(),
            Some(0x10)
        );
        // 16-char all-digit TreeHash string must parse as base-16, not base-10!
        assert_eq!(
            parse::parse_u64_hash(&json!({"h": "0000123456789012"}), "h").unwrap(),
            Some(0x0000_1234_5678_9012)
        );
        assert_eq!(
            parse::parse_u64_hash(&json!({"h": "deadbeefcafebabe"}), "h").unwrap(),
            Some(0xdead_beef_cafe_babe)
        );
        // Plain decimal shorter than 16 chars still parses as decimal.
        assert_eq!(
            parse::parse_u64_hash(&json!({"h": "42"}), "h").unwrap(),
            Some(42)
        );
    }

    #[tokio::test]
    async fn handlers_validate_numeric_types_bounds_annotate_caps_and_hover_case() {
        let cfg = DesktopConfig::default();

        // Wrong-typed width in move_window -> INVALID_ARGS
        let bad_w = exec(
            "move_window",
            json!({"app": "Notepad", "width": "bad"}),
            cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(bad_w.is_error);
        assert_eq!(bad_w.structured_content.unwrap()["code"], "INVALID_ARGS");

        // Out-of-i32 x in move_window -> INVALID_ARGS
        let big_x = exec(
            "move_window",
            json!({"app": "Notepad", "x": 9_999_999_999i64}),
            cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(big_x.is_error);
        assert_eq!(big_x.structured_content.unwrap()["code"], "INVALID_ARGS");

        // Wrong-typed max_image_edge in capture_screen -> INVALID_ARGS
        let bad_edge = exec(
            "capture_screen",
            json!({"max_image_edge": "bad"}),
            cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(bad_edge.is_error);
        assert_eq!(bad_edge.structured_content.unwrap()["code"], "INVALID_ARGS");

        // get_app_state allows include_ocr: true even when include_ax & include_screenshot are false
        let ocr_only = exec(
            "get_app_state",
            json!({"app": "NonExistentOcrAppXYZ", "include_ax": false, "include_screenshot": false, "include_ocr": true}),
            cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(ocr_only.is_error);
        assert_ne!(
            ocr_only.structured_content.as_ref().and_then(|v| v["code"].as_str()),
            Some("INVALID_ARGS"),
            "include_ocr: true must be accepted as a valid observation flag"
        );

        // annotate_screen rejects > 64 items
        let items_65: Vec<serde_json::Value> = (0..65)
            .map(|i| json!({"kind": "dot", "x": i, "y": i}))
            .collect();
        let too_many = exec(
            "annotate_screen",
            json!({"action": "show", "items": items_65}),
            cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(too_many.is_error);
        assert_eq!(too_many.structured_content.unwrap()["code"], "INVALID_ARGS");

        // annotate_screen rejects extreme coords and negative width
        let extreme = exec(
            "annotate_screen",
            json!({"action": "show", "items": [{"kind": "arrow", "x": 10, "y": 10, "to_x": 1e12, "to_y": 10}]}),
            cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(extreme.is_error);
        assert_eq!(extreme.structured_content.unwrap()["code"], "INVALID_ARGS");

        let neg_dim = exec(
            "annotate_screen",
            json!({"action": "show", "items": [{"kind": "box", "x": 10, "y": 10, "width": -5, "height": 10}]}),
            cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(neg_dim.is_error);
        assert_eq!(neg_dim.structured_content.unwrap()["code"], "INVALID_ARGS");

        // hover rejects invalid hover_method and accepts case-insensitive valid methods
        let bad_hover = exec(
            "hover",
            json!({"app": "NonExistentHoverApp", "x": 10, "y": 10, "hover_method": "bogus"}),
            cfg.clone(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(bad_hover.is_error);
        assert_eq!(bad_hover.structured_content.unwrap()["code"], "INVALID_ARGS");

        let upper_hover = exec(
            "hover",
            json!({"app": "NonExistentHoverApp", "x": 10, "y": 10, "hover_method": "AUTO"}),
            cfg,
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(upper_hover.is_error);
        assert_ne!(
            upper_hover.structured_content.as_ref().and_then(|v| v["code"].as_str()),
            Some("INVALID_ARGS")
        );
    }

    #[tokio::test]
    async fn batch_wait_honors_args_ms_rejects_negative_and_preserves_session_cache() {
        let session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();

        // Pre-populate SessionStore with a cached AX element
        session.put(crate::session::CachedAppState {
            app_key: "cachedapp".into(),
            app_name: "cachedapp".into(),
            pid: 999999,
            window_id: 777777,
            window_bounds: crate::model::Rect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            image_meta: None,
            elements: Arc::new(vec![crate::model::ElementRecord {
                index: 1,
                element_id: "rt:1.2.3".into(),
                runtime_id: vec![1, 2, 3],
                automation_id: String::new(),
                name: "Submit".into(),
                name_digest: crate::model::name_digest("Submit"),
                role: "Button".into(),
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
                window_hwnd: 777777,
                bounds: None,
                actions: vec!["invoke".into()],
            }]),
            tree_hash: 0x1234,
            ax_valid: true,
            process_start_time: None,
            last_unverified_action_sig: None,
            updated_at: std::time::Instant::now(),
        });

        // Negative ms directly or in args must return INVALID_ARGS
        let neg1 = exec(
            "batch_actions",
            json!({"steps": [{"tool": "wait", "ms": -5}], "include_state_after": false}),
            cfg.clone(),
            Arc::clone(&session),
        )
        .await;
        assert!(neg1.is_error);
        assert_eq!(neg1.structured_content.unwrap()["code"], "INVALID_ARGS");

        let neg2 = exec(
            "batch_actions",
            json!({"steps": [{"tool": "wait", "args": {"ms": -10}}], "include_state_after": false}),
            cfg.clone(),
            Arc::clone(&session),
        )
        .await;
        assert!(neg2.is_error);
        assert_eq!(neg2.structured_content.unwrap()["code"], "INVALID_ARGS");

        // args.ms fallback works and does not clobber SessionStore AX elements
        let ok_wait = exec(
            "batch_actions",
            json!({"steps": [{"tool": "wait", "args": {"ms": 15}}], "include_state_after": false}),
            cfg,
            Arc::clone(&session),
        )
        .await;
        assert!(!ok_wait.is_error);
        assert_eq!(ok_wait.structured_content.unwrap()["completed_steps"], 1);
        let after = session.get_by_window_id(777777).expect("cache preserved");
        assert_eq!(after.elements.len(), 1);
        assert_eq!(after.elements[0].name, "Submit");
    }

    #[tokio::test]
    async fn stale_element_id_without_index_returns_stale_for_secondary_action_and_set_value() {
        let session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();

        session.put(crate::session::CachedAppState {
            app_key: "staleapp".into(),
            app_name: "staleapp".into(),
            pid: 12345,
            window_id: 54321,
            window_bounds: crate::model::Rect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            image_meta: None,
            elements: Arc::new(vec![crate::model::ElementRecord {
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
        });

        let headless_linux = cfg!(target_os = "linux")
            && std::env::var_os("DISPLAY").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_none();
        let expected_code = if headless_linux {
            Some("STATE_UNAVAILABLE")
        } else {
            Some("STALE")
        };

        let r_sec = exec(
            "perform_secondary_action",
            json!({"app": "staleapp", "window_id": 54321, "element_id": "rt:stale.999", "action": "expand"}),
            cfg.clone(),
            Arc::clone(&session),
        )
        .await;
        assert!(r_sec.is_error);
        assert_eq!(
            r_sec.structured_content.as_ref().and_then(|v| v["code"].as_str()),
            expected_code
        );

        let r_val = exec(
            "set_value",
            json!({"app": "staleapp", "window_id": 54321, "element_id": "rt:stale.999", "value": "hello"}),
            cfg,
            session,
        )
        .await;
        assert!(r_val.is_error);
        assert_eq!(
            r_val.structured_content.as_ref().and_then(|v| v["code"].as_str()),
            expected_code
        );
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn wait_for_state_respects_short_timeout_on_taskbar() {
        let start = std::time::Instant::now();
        let res = exec(
            "wait_for_state",
            json!({
                "app": "Taskbar",
                "wait_for_text": "__WaystoneNeverAppearsXYZ__",
                "timeout_ms": 200,
                "settle_ms": 100
            }),
            DesktopConfig::default(),
            Arc::new(SessionStore::new()),
        )
        .await;
        let elapsed = start.elapsed();
        assert!(res.is_error, "expected timeout error");
        assert_eq!(
            res.structured_content.as_ref().and_then(|v| v["code"].as_str()),
            Some("ACTION_FAILED")
        );
        assert!(
            elapsed < std::time::Duration::from_millis(1200),
            "wait_for_state(timeout_ms=200) took too long: {elapsed:?}"
        );
    }

    #[test]
    fn som_overlay_draws_badges_while_preserving_clean_dhash() {
        let w = 320u32;
        let h = 240u32;
        let mut bgra = vec![40u8; (w as usize) * (h as usize) * 4];
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let wb = crate::model::Rect {
            x: 100.0,
            y: 50.0,
            width: 320.0,
            height: 240.0,
        };
        let els = vec![
            crate::model::ElementRecord {
                index: 1,
                element_id: "aid:Button:save".into(),
                runtime_id: vec![],
                automation_id: "save".into(),
                name: "Save".into(),
                name_digest: crate::model::name_digest("Save"),
                role: "Button".into(),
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
                window_hwnd: 1,
                bounds: Some(crate::model::Rect {
                    x: 120.0,
                    y: 80.0,
                    width: 60.0,
                    height: 28.0,
                }),
                actions: vec!["invoke".into()],
            },
            crate::model::ElementRecord {
                index: 2,
                element_id: "aid:Edit:pw".into(),
                runtime_id: vec![],
                automation_id: "pw".into(),
                name: "Password".into(),
                name_digest: crate::model::name_digest("Password"),
                role: "Edit".into(),
                class_name: String::new(),
                value: Some("[REDACTED]".into()),
                is_enabled: true,
                is_focused: false,
                is_password: true,
                toggle_state: None,
                expand_state: None,
                is_selected: None,
                is_read_only: None,
                is_offscreen: false,
                native_hwnd: 0,
                window_hwnd: 1,
                bounds: Some(crate::model::Rect {
                    x: 120.0,
                    y: 120.0,
                    width: 100.0,
                    height: 24.0,
                }),
                actions: vec![],
            },
        ];
        let som = crate::image_enc::SomOverlayContext {
            elements: &els,
            window_bounds: wb,
            extra_offset_x: 0.0,
            extra_offset_y: 0.0,
        };
        let (plain_b64, plain_meta) = crate::image_enc::capture_slice_to_encoded_image_with_som(
            &bgra,
            w,
            h,
            640,
            crate::image_enc::ImageFormat::Png,
            2_000_000,
            None,
            true,
            None,
        )
        .unwrap();
        let (som_b64, som_meta) = crate::image_enc::capture_slice_to_encoded_image_with_som(
            &bgra,
            w,
            h,
            640,
            crate::image_enc::ImageFormat::Png,
            2_000_000,
            None,
            true,
            Some(&som),
        )
        .unwrap();
        // Encoded pixels differ (badge drawn), but clean dHash matches!
        assert_ne!(plain_b64, som_b64);
        assert_eq!(plain_meta.image_hash, som_meta.image_hash);
    }

    #[test]
    fn region_zoom_and_ax_diff_tree_and_safety_scope_work() {
        let origin = crate::model::Rect {
            x: 0.0,
            y: 0.0,
            width: 3840.0,
            height: 2160.0,
        };
        // Normalized 0..=1000 top-right quadrant -> 1920x1080 crop at (1920, 0)
        let norm_spec = crate::model::RegionSpec {
            rect: crate::model::Rect {
                x: 500.0,
                y: 0.0,
                width: 500.0,
                height: 500.0,
            },
            coord_space: crate::model::CoordSpace::Normalized,
            screenshot_id: None,
        };
        let resolved = crate::session::resolve_region_to_local_pixels(&norm_spec, origin, None).unwrap();
        assert!((resolved.x - 1920.0).abs() < 1e-6);
        assert!((resolved.width - 1920.0).abs() < 1e-6);
        assert!((resolved.height - 1080.0).abs() < 1e-6);

        // Screenshot-space zoomed crop chains off prior cached ImageMeta
        let meta = crate::model::ImageMeta {
            width: 1280,
            height: 720,
            scale_x: 3.0,
            scale_y: 3.0,
            offset_x: 0.0,
            offset_y: 0.0,
            raw_bytes: 50_000,
            budget_scaled: false,
            max_image_bytes: 110_000,
            screenshot_id: "ss-zoom-1".into(),
            is_region: false,
            mime_type: "image/jpeg".into(),
            image_hash: String::new(),
            changed_regions: vec![],
            changed_ratio: None,
            patch_grid: vec![],
        };
        let ss_spec = crate::model::RegionSpec {
            rect: crate::model::Rect {
                x: 100.0,
                y: 50.0,
                width: 200.0,
                height: 100.0,
            },
            coord_space: crate::model::CoordSpace::Screenshot,
            screenshot_id: Some("ss-zoom-1".into()),
        };
        let z = crate::session::resolve_region_to_local_pixels(&ss_spec, origin, Some(&meta)).unwrap();
        assert!((z.x - 300.0).abs() < 1e-6);
        assert!((z.y - 150.0).abs() < 1e-6);
        assert!((z.width - 600.0).abs() < 1e-6);
        assert!((z.height - 300.0).abs() < 1e-6);

        // AX diff tree shows +, ~, - accurately with rich state flags
        let mk = |idx: usize, id: &str, name: &str, exp: Option<&str>, sel: Option<bool>| {
            crate::model::ElementRecord {
                index: idx,
                element_id: id.into(),
                runtime_id: vec![],
                automation_id: String::new(),
                name: name.into(),
                name_digest: crate::model::name_digest(name),
                role: "TreeItem".into(),
                class_name: String::new(),
                value: None,
                is_enabled: true,
                is_focused: false,
                is_password: false,
                toggle_state: None,
                expand_state: exp.map(ToString::to_string),
                is_selected: sel,
                is_read_only: Some(true),
                is_offscreen: false,
                native_hwnd: 0,
                window_hwnd: 1,
                bounds: None,
                actions: vec!["scroll_into_view".into()],
            }
        };
        let prev = vec![
            mk(1, "el:1", "Folder A", Some("collapsed"), Some(false)),
            mk(2, "el:2", "Old Item", None, None),
        ];
        let curr = vec![
            mk(1, "el:1", "Folder A", Some("expanded"), Some(true)),
            mk(2, "el:3", "New Child", None, None),
        ];
        let diff = crate::model::compute_ax_diff_tree(&prev, &curr, origin);
        assert!(diff.contains("~ [1] TreeItem \"Folder A\" (expanded) (selected) (read-only)"));
        assert!(diff.contains("+ [2] TreeItem \"New Child\""));
        assert!(diff.contains("- [2] TreeItem \"Old Item\" (el:2)"));

        // Safety app allowlist
        assert!(crate::safety::is_app_allowed("notepad", "Untitled", &[]));
        assert!(crate::safety::is_app_allowed(
            "notepad",
            "Untitled",
            &["notepad".into()]
        ));
        assert!(!crate::safety::is_app_allowed(
            "powershell",
            "Admin",
            &["notepad".into()]
        ));
    }

    #[tokio::test]
    async fn read_only_mode_blocks_mutations_and_batch_supports_optional_steps() {
        let session = Arc::new(SessionStore::new());
        let mut ro_map = std::collections::BTreeMap::new();
        ro_map.insert("WAYSTONE_DESKTOP_READ_ONLY".into(), "1".into());
        let ro_cfg = DesktopConfig::from_env_map(&ro_map);
        assert!(ro_cfg.read_only);

        let blocked = exec(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10}),
            ro_cfg.clone(),
            Arc::clone(&session),
        )
        .await;
        assert!(blocked.is_error);
        assert_eq!(blocked.structured_content.unwrap()["code"], "PERM_DENIED");

        let blocked_clip_write = exec(
            "clipboard",
            json!({"action": "write", "text": "hello"}),
            ro_cfg.clone(),
            Arc::clone(&session),
        )
        .await;
        assert!(blocked_clip_write.is_error);
        assert_eq!(
            blocked_clip_write.structured_content.unwrap()["code"],
            "PERM_DENIED"
        );

        let allowed_annotate = exec(
            "annotate_screen",
            json!({"action": "clear"}),
            ro_cfg,
            Arc::clone(&session),
        )
        .await;
        assert!(!allowed_annotate.is_error);

        // Batch with an optional failing step continues and completes subsequent wait step!
        let batch_res = exec(
            "batch_actions",
            json!({
                "steps": [
                    {"tool": "click", "optional": true, "args": {"app": "NonExistentAppXYZ123", "x": 10, "y": 10}},
                    {"tool": "wait", "ms": 15}
                ],
                "include_state_after": false
            }),
            DesktopConfig::default(),
            session,
        )
        .await;
        assert!(!batch_res.is_error, "batch with optional failing step should succeed");
        let sc = batch_res.structured_content.unwrap();
        assert_eq!(sc["completed_steps"], 1);
        assert_eq!(sc["skipped_optional_steps"].as_array().unwrap().len(), 1);
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn live_windows_element_at_point_and_get_focused_element_smoke() {
        let session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();

        let hit = exec(
            "element_at_point",
            json!({"x": 100, "y": 100, "coord_space": "screen"}),
            cfg.clone(),
            Arc::clone(&session),
        )
        .await;
        assert!(!hit.is_error, "element_at_point failed: {:?}", hit.content);
        let hit_text = match &hit.content[0] {
            DesktopContent::Text(t) => t,
            _ => panic!("expected text"),
        };
        let hit_json: Value = serde_json::from_str(hit_text).unwrap();
        assert_eq!(hit_json["screen_x"], 100.0);
        assert_eq!(hit_json["screen_y"], 100.0);

        let focused = exec("get_focused_element", json!({}), cfg, session).await;
        assert!(
            !focused.is_error,
            "get_focused_element failed: {:?}",
            focused.content
        );
    }

    #[tokio::test]
    async fn app_input_guards_and_verify_patch_reject_bogus_screenshot_id() {
        let session = Arc::new(SessionStore::new());
        let cfg = DesktopConfig::default();

        // Linux D: wildcard "*" and hex window ID in `app` are rejected with InvalidArgs.
        let star = exec("get_app_state", json!({"app": "*"}), cfg.clone(), Arc::clone(&session)).await;
        assert!(star.is_error);
        assert_eq!(star.structured_content.unwrap()["code"], "INVALID_ARGS");

        let hex = exec("get_app_state", json!({"app": "0x2800004"}), cfg.clone(), Arc::clone(&session)).await;
        assert!(hex.is_error);
        assert_eq!(hex.structured_content.unwrap()["code"], "INVALID_ARGS");

        // Linux D-1 / I-1: punctuation-only query does not match; error tokens strip control/HTML chars and cap length.
        assert_eq!(
            crate::backend::common::match_linux_app_query(
                "-",
                "Antigravity",
                "antigravity-app",
                "antigravity-app",
                "antigravity-app",
                1234,
            ),
            None
        );
        let sanitized = crate::model::sanitize_error_token("<script>alert(1)</script>\0\n\t");
        assert!(!sanitized.contains('<') && !sanitized.contains('>') && !sanitized.contains('\0'));

        // Linux D-2: unknown window_id returns STALE with actionable list_apps/list_windows hint
        // (or STATE_UNAVAILABLE on headless Linux CI without DISPLAY/WAYLAND_DISPLAY).
        let close_confirmed = exec(
            "manage_window",
            json!({"window_id": 999_999_999, "action": "close", "confirm": true}),
            cfg.clone(),
            Arc::clone(&session),
        )
        .await;
        assert!(close_confirmed.is_error);
        let close_code = close_confirmed
            .structured_content
            .as_ref()
            .and_then(|v| v["code"].as_str());
        if close_code == Some("STALE") {
            let stale_txt = match &close_confirmed.content[0] {
                crate::DesktopContent::Text(t) => t.as_str(),
                _ => "",
            };
            assert!(
                stale_txt.contains("list_apps") && stale_txt.contains("list_windows"),
                "Stale error should suggest list_apps/list_windows, got: {stale_txt}"
            );
        } else {
            assert_eq!(
                close_code,
                Some("STATE_UNAVAILABLE"),
                "Expected STALE or headless STATE_UNAVAILABLE, got: {close_code:?}"
            );
        }

        // WS-0021: every Desktop Pilot schema property has a description (including nested drag/region/annotate/batch).
        for def in schema::all_tool_definitions() {
            if let Some(props) = def.input_schema.get("properties").and_then(|v| v.as_object()) {
                for (k, v) in props {
                    assert!(
                        v.get("description").and_then(|d| d.as_str()).is_some_and(|s| !s.is_empty()),
                        "Desktop Pilot tool `{}` property `{k}` missing description",
                        def.name
                    );
                }
            }
        }
    }
}
