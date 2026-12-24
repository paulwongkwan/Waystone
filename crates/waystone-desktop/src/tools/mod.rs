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
    use std::sync::Arc;

    #[test]
    fn all_19_tools_have_strict_object_schemas_and_global_default_on() {
        let defs = all_tool_definitions();
        assert_eq!(defs.len(), 23);
        for d in defs {
            assert_eq!(d.input_schema["type"], "object");
            assert_eq!(d.input_schema["additionalProperties"], false);
            assert!(!d.description.trim().is_empty());
        }
        let os_defs = tool_definitions();
        #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
        assert_eq!(os_defs.len(), 23);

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

        let empty_batch = execute_tool(
            "batch_actions",
            json!({"app": "Notepad", "steps": []}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(empty_batch.is_error);
        assert_eq!(empty_batch.structured_content.unwrap()["code"], "INVALID_ARGS");

        let bad_tool = execute_tool(
            "batch_actions",
            json!({"app": "Notepad", "steps": [{"tool": "capture_screen", "args": {}}]}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(bad_tool.is_error);
        assert_eq!(bad_tool.structured_content.unwrap()["code"], "INVALID_ARGS");

        let wait_only = execute_tool(
            "batch_actions",
            json!({"steps": [{"tool": "wait", "ms": 15}], "include_state_after": false}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(!wait_only.is_error);
        assert_eq!(wait_only.structured_content.unwrap()["completed_steps"], 1);

        let clear_res = execute_tool(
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

        let r1 = execute_tool(
            "get_app_state",
            json!({"app": "Notepad", "include_ax": false, "include_screenshot": false}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r1.is_error);
        assert_eq!(r1.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r2 = execute_tool(
            "click",
            json!({"app": "NonExistentAppXYZ123", "x": 10, "y": 10, "click_method": "global"}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r2.is_error);

        let r3 = execute_tool(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10, "click_count": 4}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r3.is_error);
        assert_eq!(r3.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r4 = execute_tool(
            "type_text",
            json!({"app": "Notepad", "text": ""}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r4.is_error);
        assert_eq!(r4.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r5 = execute_tool(
            "click",
            json!({"app": "Notepad", "x": 10, "y": 10, "coord_space": "bogus"}),
            cfg.clone(),
            Arc::clone(&svc_session),
        )
        .await;
        assert!(r5.is_error);
        assert_eq!(r5.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r6 = execute_tool(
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

        let r7 = execute_tool(
            "scroll",
            json!({"app": "Notepad", "direction": "down", "x": 10, "y": 10, "pages": 0}),
            DesktopConfig::default(),
            Arc::new(SessionStore::new()),
        )
        .await;
        assert!(r7.is_error);
        assert_eq!(r7.structured_content.unwrap()["code"], "INVALID_ARGS");

        let r8 = execute_tool(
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
        let res = execute_tool("list_apps", json!({}), cfg, svc_session).await;
        assert!(!res.is_error);
        let DesktopContent::Text(ref txt) = res.content[0] else {
            panic!("Expected text output");
        };
        let parsed: Value = serde_json::from_str(txt).unwrap();
        assert!(parsed.get("apps").and_then(|v| v.as_array()).is_some());

        let svc_session2 = Arc::new(SessionStore::new());
        let d_res = execute_tool("list_displays", json!({}), DesktopConfig::default(), svc_session2).await;
        assert!(!d_res.is_error);
        let DesktopContent::Text(ref d_txt) = d_res.content[0] else {
            panic!("Expected text output");
        };
        let d_parsed: Value = serde_json::from_str(d_txt).unwrap();
        assert_eq!(d_parsed["coordinate_space"], "physical_screen_pixels");
        assert!(d_parsed["coordinate_note"].as_str().unwrap().contains("negative"));
        assert!(!d_parsed["displays"].as_array().unwrap().is_empty());
        assert!(d_parsed["virtual_bounds"]["width"].as_f64().unwrap() > 0.0);

        let cap_res = execute_tool(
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
        let _ = execute_tool(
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

        let _ = execute_tool(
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
        let mv_zero = execute_tool(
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
        let no_args_batch = execute_tool(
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
        let neg_reg = execute_tool(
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
}
