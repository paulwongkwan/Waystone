#![allow(dead_code)]

use std::collections::HashMap;

use crate::model::{
    compute_logical_element_id, format_element_line, is_interactive_or_stateful,
    is_prunable_wrapper, is_redundant_child_text, limit_text, name_digest, redact_if_password,
    redact_secrets_in_text, ElementRecord, Rect, TextLimit,
};

pub const ROLE_PASSWORD_TEXT: u32 = 40;
pub const MAX_ATSPI_NODES: usize = 3000;
pub const MAX_ATSPI_DEPTH: usize = 48;
pub const PRESS_ACTIONS: [&str; 6] = ["click", "press", "activate", "toggle", "jump", "open"];

pub mod state {
    pub const CHECKED: u32 = 4;
    pub const ENABLED: u32 = 8;
    pub const FOCUSED: u32 = 12;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
    pub const VISIBLE: u32 = 30;
}

pub fn has_state(states: &[u32], bit: u32) -> bool {
    states
        .get((bit / 32) as usize)
        .is_some_and(|w| w & (1 << (bit % 32)) != 0)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ObjRef {
    pub bus: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AtspiNodeInfo {
    pub role: u32,
    pub role_name: String,
    pub name: String,
    pub description: String,
    pub states: Vec<u32>,
    pub interfaces: Vec<String>,
    pub extents: Option<[i32; 4]>,
}

impl AtspiNodeInfo {
    pub fn is_password(&self) -> bool {
        self.role == ROLE_PASSWORD_TEXT || self.role_name.eq_ignore_ascii_case("password text")
    }

    pub fn has_iface(&self, iface: &str) -> bool {
        self.interfaces
            .iter()
            .any(|i| i == iface || i.rsplit('.').next() == Some(iface))
    }
}

pub fn normalize_atspi_role(role_name: &str, is_password: bool) -> &'static str {
    if is_password {
        return "Edit";
    }
    match role_name.to_ascii_lowercase().as_str() {
        "push button" | "toggle button" | "button" => "Button",
        "text" | "entry" | "editbar" | "password text" => "Edit",
        "terminal" => "Terminal",
        "link" => "Link",
        "page tab" => "TabItem",
        "menu item" | "check menu item" | "radio menu item" => "MenuItem",
        "table cell" => "DataItem",
        "list item" | "table row" | "tree item" => "ListItem",
        "check box" => "CheckBox",
        "radio button" => "RadioButton",
        "combo box" => "ComboBox",
        "slider" | "spin button" => "Slider",
        "label" | "static" | "paragraph" | "heading" | "caption" => "Text",
        "image" | "icon" => "Image",
        "frame" | "window" | "dialog" => "Window",
        "document frame" | "document web" => "Document",
        _ => "Group",
    }
}

pub trait AtspiSource {
    fn apps(&mut self) -> Result<Vec<ObjRef>, String>;
    fn pid(&mut self, bus: &str) -> Option<u32>;
    fn info(&mut self, obj: &ObjRef) -> Result<AtspiNodeInfo, String>;
    fn children(&mut self, obj: &ObjRef) -> Result<Vec<ObjRef>, String>;
    fn text(&mut self, obj: &ObjRef, max: i32) -> Option<String>;
    fn actions(&mut self, obj: &ObjRef) -> Vec<String>;
    fn do_action(&mut self, obj: &ObjRef, preferred: &[&str]) -> Result<(), String>;
    fn grab_focus(&mut self, obj: &ObjRef) -> Result<(), String>;
    fn set_text(&mut self, obj: &ObjRef, value: &str) -> Result<(), String>;
}

pub struct WalkedAtspiTree {
    pub elements: Vec<ElementRecord>,
    pub obj_by_element_id: HashMap<String, ObjRef>,
    pub lines: Vec<String>,
    pub visited: usize,
    pub truncated_by_nodes: bool,
    pub truncated_by_depth: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn walk_atspi_app(
    src: &mut dyn AtspiSource,
    target_pid: u32,
    start_time: Option<u64>,
    probe_start_time: &dyn Fn(u32) -> Option<u64>,
    window_id: i64,
    window_bounds: Rect,
    max_depth: usize,
    max_nodes: usize,
    text_limit: TextLimit,
) -> Result<WalkedAtspiTree, String> {
    walk_atspi_app_ext(
        src,
        target_pid,
        start_time,
        probe_start_time,
        window_id,
        window_bounds,
        max_depth,
        max_nodes,
        text_limit,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn walk_atspi_app_ext(
    src: &mut dyn AtspiSource,
    target_pid: u32,
    start_time: Option<u64>,
    probe_start_time: &dyn Fn(u32) -> Option<u64>,
    window_id: i64,
    window_bounds: Rect,
    max_depth: usize,
    max_nodes: usize,
    text_limit: TextLimit,
    interactive_only: bool,
) -> Result<WalkedAtspiTree, String> {
    if let Some(expected_st) = start_time {
        if probe_start_time(target_pid) != Some(expected_st) {
            return Err("Target process exited or PID was reused".into());
        }
    }
    let mut target_roots = Vec::new();
    let mut owned_buses = HashMap::new();
    for app in src.apps()? {
        if src.pid(&app.bus) == Some(target_pid) {
            owned_buses.insert(app.bus.clone(), true);
            target_roots.push(app);
        }
    }

    let mut out = WalkedAtspiTree {
        elements: Vec::new(),
        obj_by_element_id: HashMap::new(),
        lines: Vec::new(),
        visited: 0,
        truncated_by_nodes: false,
        truncated_by_depth: false,
    };
    let mut id_counts: HashMap<String, usize> = HashMap::new();

    #[allow(clippy::too_many_arguments)]
    fn visit(
        src: &mut dyn AtspiSource,
        obj: &ObjRef,
        target_pid: u32,
        owned_buses: &mut HashMap<String, bool>,
        window_id: i64,
        window_bounds: Rect,
        depth: usize,
        max_depth: usize,
        max_nodes: usize,
        text_limit: TextLimit,
        interactive_only: bool,
        parent_name: &str,
        under_password: bool,
        id_counts: &mut HashMap<String, usize>,
        out: &mut WalkedAtspiTree,
    ) {
        if depth > max_depth {
            out.truncated_by_depth = true;
            return;
        }
        if out.elements.len() >= max_nodes || out.visited >= MAX_ATSPI_NODES {
            out.truncated_by_nodes = true;
            return;
        }
        out.visited += 1;

        let Ok(info) = src.info(obj) else {
            return;
        };
        if depth > 0 && !has_state(&info.states, state::SHOWING) {
            return;
        }
        let is_pw = under_password || info.is_password();
        let role = normalize_atspi_role(&info.role_name, is_pw).to_string();
        let raw_name = if !info.name.trim().is_empty() {
            &info.name
        } else {
            &info.description
        };
        let name = limit_text(&redact_secrets_in_text(raw_name), text_limit);
        let value = if is_pw {
            Some("[REDACTED]".to_string())
        } else if matches!(role.as_str(), "Edit" | "Terminal" | "ComboBox") && info.has_iface("Text") {
            src.text(obj, 500)
                .filter(|s| !s.is_empty())
                .map(|s| limit_text(&redact_if_password(&s, false), text_limit))
        } else {
            None
        };
        let is_enabled =
            has_state(&info.states, state::ENABLED) || has_state(&info.states, state::SENSITIVE);
        let is_focused = has_state(&info.states, state::FOCUSED);
        let toggle_state = if role == "CheckBox" || role == "RadioButton" {
            Some(if has_state(&info.states, state::CHECKED) {
                "checked".to_string()
            } else {
                "unchecked".to_string()
            })
        } else {
            None
        };
        let bounds = info.extents.and_then(|[x, y, w, h]| {
            if w > 0 && h > 0 {
                Some(Rect {
                    x: x as f64,
                    y: y as f64,
                    width: w as f64,
                    height: h as f64,
                })
            } else {
                None
            }
        });
        let actions = if !is_pw && info.has_iface("Action") {
            src.actions(obj)
        } else {
            Vec::new()
        };

        let prune = depth > 0
            && !is_pw
            && (is_prunable_wrapper(&role, &name, value.as_deref(), &actions, is_focused)
                || is_redundant_child_text(&role, &name, value.as_deref(), &actions, is_focused, parent_name)
                || (interactive_only
                    && !is_interactive_or_stateful(&role, &actions, value.as_deref(), is_focused)));
        let next_parent_name = if !name.is_empty() {
            name.clone()
        } else {
            parent_name.to_string()
        };

        let child_depth = if prune {
            depth
        } else {
            let idx = out.elements.len() + 1;
            let digest = name_digest(&name);
            let base_key = format!("{role}\0{digest}");
            let occ = {
                let c = id_counts.entry(base_key).or_insert(0);
                *c += 1;
                *c
            };
            let element_id = compute_logical_element_id(&role, "", &digest, occ);
            let rec = ElementRecord {
                index: idx,
                element_id: element_id.clone(),
                runtime_id: vec![],
                automation_id: String::new(),
                name,
                name_digest: digest,
                role,
                class_name: String::new(),
                value,
                is_enabled,
                is_focused,
                is_password: is_pw,
                toggle_state,
                native_hwnd: 0,
                window_hwnd: window_id,
                bounds,
                actions,
            };
            out.lines.push(format_element_line(depth, &rec, window_bounds));
            out.obj_by_element_id.insert(element_id, obj.clone());
            out.elements.push(rec);
            depth + 1
        };

        // Never walk children inside a password field subtree
        if is_pw {
            return;
        }

        for child in src.children(obj).unwrap_or_default() {
            if child.bus != obj.bus {
                let allowed = *owned_buses
                    .entry(child.bus.clone())
                    .or_insert_with(|| src.pid(&child.bus) == Some(target_pid));
                if !allowed {
                    continue;
                }
            }
            visit(
                src,
                &child,
                target_pid,
                owned_buses,
                window_id,
                window_bounds,
                child_depth,
                max_depth,
                max_nodes,
                text_limit,
                interactive_only,
                &next_parent_name,
                false,
                id_counts,
                out,
            );
        }
    }

    for root in target_roots {
        visit(
            src,
            &root,
            target_pid,
            &mut owned_buses,
            window_id,
            window_bounds,
            0,
            max_depth,
            max_nodes,
            text_limit,
            interactive_only,
            "",
            false,
            &mut id_counts,
            &mut out,
        );
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    type FakeNodeEntry = (AtspiNodeInfo, Vec<ObjRef>, Option<String>, Vec<String>);

    #[derive(Default)]
    struct FakeAtspiBus {
        pids: HashMap<String, u32>,
        nodes: HashMap<ObjRef, FakeNodeEntry>,
        text_reads: Vec<ObjRef>,
        info_reads: Vec<ObjRef>,
    }

    fn obj(bus: &str, path: &str) -> ObjRef {
        ObjRef {
            bus: bus.into(),
            path: path.into(),
        }
    }

    impl AtspiSource for FakeAtspiBus {
        fn apps(&mut self) -> Result<Vec<ObjRef>, String> {
            Ok(vec![obj(":1.5", "/root"), obj(":1.9", "/root")])
        }
        fn pid(&mut self, bus: &str) -> Option<u32> {
            self.pids.get(bus).copied()
        }
        fn info(&mut self, o: &ObjRef) -> Result<AtspiNodeInfo, String> {
            self.info_reads.push(o.clone());
            self.nodes.get(o).map(|n| n.0.clone()).ok_or("gone".into())
        }
        fn children(&mut self, o: &ObjRef) -> Result<Vec<ObjRef>, String> {
            self.nodes.get(o).map(|n| n.1.clone()).ok_or("gone".into())
        }
        fn text(&mut self, o: &ObjRef, _max: i32) -> Option<String> {
            self.text_reads.push(o.clone());
            self.nodes.get(o).and_then(|n| n.2.clone())
        }
        fn actions(&mut self, o: &ObjRef) -> Vec<String> {
            self.nodes.get(o).map(|n| n.3.clone()).unwrap_or_default()
        }
        fn do_action(&mut self, _o: &ObjRef, _preferred: &[&str]) -> Result<(), String> {
            Ok(())
        }
        fn grab_focus(&mut self, _o: &ObjRef) -> Result<(), String> {
            Ok(())
        }
        fn set_text(&mut self, _o: &ObjRef, _value: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn walks_only_target_pid_and_never_reads_password_or_other_app() {
        let mut bus = FakeAtspiBus::default();
        bus.pids.insert(":1.5".into(), 10);
        bus.pids.insert(":1.9".into(), 20);
        let showing = vec![(1 << state::ENABLED) | (1 << state::SHOWING) | (1 << state::VISIBLE), 0];
        bus.nodes.insert(
            obj(":1.5", "/root"),
            (
                AtspiNodeInfo {
                    role: 75,
                    role_name: "application".into(),
                    name: "app".into(),
                    states: showing.clone(),
                    interfaces: vec!["Accessible".into()],
                    ..Default::default()
                },
                vec![obj(":1.5", "/pw"), obj(":1.5", "/btn"), obj(":1.9", "/evil")],
                None,
                vec![],
            ),
        );
        bus.nodes.insert(
            obj(":1.5", "/pw"),
            (
                AtspiNodeInfo {
                    role: ROLE_PASSWORD_TEXT,
                    role_name: "password text".into(),
                    name: "Password".into(),
                    states: showing.clone(),
                    interfaces: vec!["Accessible".into(), "Text".into()],
                    ..Default::default()
                },
                vec![obj(":1.5", "/pw/child")],
                Some("secret".into()),
                vec![],
            ),
        );
        bus.nodes.insert(
            obj(":1.5", "/pw/child"),
            (
                AtspiNodeInfo {
                    role: 29,
                    role_name: "label".into(),
                    name: "Inner".into(),
                    states: showing.clone(),
                    ..Default::default()
                },
                vec![],
                None,
                vec![],
            ),
        );
        bus.nodes.insert(
            obj(":1.5", "/btn"),
            (
                AtspiNodeInfo {
                    role: 43,
                    role_name: "push button".into(),
                    name: "Go".into(),
                    states: showing.clone(),
                    interfaces: vec!["Accessible".into(), "Action".into()],
                    extents: Some([10, 20, 80, 30]),
                    ..Default::default()
                },
                vec![],
                None,
                vec!["click".into()],
            ),
        );
        bus.nodes.insert(
            obj(":1.9", "/root"),
            (
                AtspiNodeInfo {
                    role: 75,
                    role_name: "application".into(),
                    name: "other".into(),
                    states: showing,
                    ..Default::default()
                },
                vec![],
                None,
                vec![],
            ),
        );

        let walked = walk_atspi_app(
            &mut bus,
            10,
            Some(99),
            &|pid| (pid == 10).then_some(99),
            1,
            Rect { x: 0.0, y: 0.0, width: 400.0, height: 300.0 },
            40,
            1000,
            TextLimit::Default500,
        )
        .unwrap();

        assert!(!bus.text_reads.contains(&obj(":1.5", "/pw")));
        assert!(!bus.info_reads.contains(&obj(":1.5", "/pw/child")));
        assert!(!bus.info_reads.contains(&obj(":1.9", "/evil")));
        assert!(walked.elements.iter().any(|e| e.role == "Button" && e.name == "Go"));
        let pw_rec = walked.elements.iter().find(|e| e.name == "Password").unwrap();
        assert_eq!(pw_rec.value.as_deref(), Some("[REDACTED]"));
    }
}
