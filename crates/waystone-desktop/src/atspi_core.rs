#![allow(dead_code)]

use std::collections::HashMap;

use crate::model::{
    compute_logical_element_id, format_element_line, is_interactive_or_stateful,
    is_prunable_wrapper, is_redundant_child_text, limit_text, name_digest, redact_if_password,
    redact_secrets_in_text, DisplayLayout, ElementRecord, Rect, TextLimit, WindowInfo,
};

pub const ROLE_PASSWORD_TEXT: u32 = 40;
pub const MAX_ATSPI_NODES: usize = 3000;
pub const MAX_ATSPI_DEPTH: usize = 48;
pub const PRESS_ACTIONS: [&str; 6] = ["click", "press", "activate", "toggle", "jump", "open"];

pub mod state {
    pub const ACTIVE: u32 = 1;
    pub const CHECKED: u32 = 4;
    pub const EDITABLE: u32 = 7;
    pub const ENABLED: u32 = 8;
    pub const EXPANDABLE: u32 = 9;
    pub const EXPANDED: u32 = 10;
    pub const FOCUSED: u32 = 12;
    pub const ICONIFIED: u32 = 14;
    pub const SELECTED: u32 = 23;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
    pub const VISIBLE: u32 = 30;
    pub const INDETERMINATE: u32 = 33;
    pub const READ_ONLY: u32 = 42;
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

/// Maps standard numeric `AtspiRole` IDs (returned by `org.a11y.atspi.Cache.GetItems`) to
/// AT-SPI2 role names compatible with `normalize_atspi_role`.
pub fn role_name_from_id(role: u32) -> &'static str {
    match role {
        2 => "alert",
        7 => "check box",
        8 => "check menu item",
        11 => "combo box",
        14 => "dialog",
        19 => "entry",
        23 => "frame",
        26 => "icon",
        27 => "image",
        29 => "label",
        31 => "list item",
        33 => "menu",
        34 => "menu bar",
        35 => "menu item",
        37 => "page tab",
        38 => "page tab list",
        39 => "panel",
        40 => "password text",
        41 => "popup menu",
        42 => "progress bar",
        43 => "push button",
        44 => "radio button",
        45 => "radio menu item",
        48 => "scroll bar",
        51 => "slider",
        52 => "spin button",
        55 => "table",
        56 => "table cell",
        60 => "terminal",
        61 => "text",
        62 => "toggle button",
        63 => "tool bar",
        64 => "tool tip",
        65 => "tree",
        66 => "tree table",
        69 => "window",
        72 => "paragraph",
        75 => "application",
        80 => "document frame",
        81 => "document web",
        82 => "heading",
        87 => "link",
        89 => "table row",
        90 => "tree item",
        117 => "static",
        _ => "",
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
    fn prefetch_app(&mut self, _bus: &str) {}
    fn info(&mut self, obj: &ObjRef) -> Result<AtspiNodeInfo, String>;
    fn children(&mut self, obj: &ObjRef) -> Result<Vec<ObjRef>, String>;
    fn text(&mut self, obj: &ObjRef, max: i32) -> Option<String>;
    fn actions(&mut self, obj: &ObjRef) -> Vec<String>;
    fn do_action(&mut self, obj: &ObjRef, preferred: &[&str]) -> Result<(), String>;
    fn grab_focus(&mut self, obj: &ObjRef) -> Result<(), String>;
    fn set_text(&mut self, obj: &ObjRef, value: &str) -> Result<(), String>;
    fn scroll_into_view(&mut self, _obj: &ObjRef) -> Result<(), String> {
        Err("AT-SPI2 ScrollTo is not supported by this source".into())
    }
    fn step_value(&mut self, _obj: &ObjRef, _increment: bool) -> Result<(), String> {
        Err("AT-SPI2 Value stepping is not supported by this source".into())
    }
    fn selected_text(&mut self, _obj: &ObjRef, _max: i32) -> Option<String> {
        None
    }
    fn accessible_at_point(&mut self, _obj: &ObjRef, _x: i32, _y: i32) -> Option<ObjRef> {
        None
    }
    fn caret_rect(&mut self, _obj: &ObjRef) -> Option<Rect> {
        None
    }
    fn select_item(&mut self, _obj: &ObjRef) -> Result<(), String> {
        Err("AT-SPI2 Selection interface is not supported by this source".into())
    }
    fn insert_text_at_caret(&mut self, _obj: &ObjRef, _text: &str) -> Result<(), String> {
        Err("AT-SPI2 EditableText.InsertText is not supported by this source".into())
    }
}

pub struct WalkedAtspiTree {
    pub elements: Vec<ElementRecord>,
    pub obj_by_element_id: HashMap<String, ObjRef>,
    pub lines: Vec<String>,
    pub visited: usize,
    pub truncated_by_nodes: bool,
    pub truncated_by_depth: bool,
    pub focused_summary: Option<String>,
    pub selected_text: Option<String>,
    pub caret_rect: Option<Rect>,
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
        focused_summary: None,
        selected_text: None,
        caret_rect: None,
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
        let is_offscreen =
            !has_state(&info.states, state::SHOWING) || !has_state(&info.states, state::VISIBLE);
        let toggle_state = if role == "CheckBox" || role == "RadioButton" {
            Some(if has_state(&info.states, state::INDETERMINATE) {
                "indeterminate".to_string()
            } else if has_state(&info.states, state::CHECKED) {
                "checked".to_string()
            } else {
                "unchecked".to_string()
            })
        } else {
            None
        };
        let expand_state = if has_state(&info.states, state::EXPANDED) {
            Some("expanded".to_string())
        } else if has_state(&info.states, state::EXPANDABLE) {
            Some("collapsed".to_string())
        } else {
            None
        };
        let is_selected = if has_state(&info.states, state::SELECTED) {
            Some(true)
        } else {
            None
        };
        let is_read_only = if has_state(&info.states, state::READ_ONLY)
            || (matches!(role.as_str(), "Edit" | "Document")
                && !has_state(&info.states, state::EDITABLE))
        {
            Some(true)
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
        let mut actions = if !is_pw && info.has_iface("Action") {
            src.actions(obj)
        } else {
            Vec::new()
        };
        if !is_pw && info.has_iface("Component") && !actions.iter().any(|a| a == "scroll_into_view")
        {
            actions.push("scroll_into_view".to_string());
        }
        if is_focused && out.focused_summary.is_none() {
            out.focused_summary = Some(if name.is_empty() {
                role.clone()
            } else {
                format!("{role} \"{name}\"")
            });
            if !is_pw && info.has_iface("Text") {
                out.selected_text = src
                    .selected_text(obj, 500)
                    .filter(|s| !s.is_empty())
                    .map(|s| limit_text(&redact_if_password(&s, false), text_limit));
                out.caret_rect = src.caret_rect(obj);
            }
        }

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
                expand_state,
                is_selected,
                is_read_only,
                is_offscreen,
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
        src.prefetch_app(&root.bus);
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

/// Computes a stable positive synthetic window ID for AT-SPI2-discovered Wayland windows
/// (tagged with bit 61 so it never collides with X11/Hyprland/Sway/Niri window IDs).
pub fn synthetic_atspi_window_id(pid: u32, path: &str) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in pid.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for b in path.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    ((h & 0x1fff_ffff_ffff_ffff) | 0x2000_0000_0000_0000) as i64
}

/// Universal pure-Rust window enumeration via AT-SPI2 (`org.a11y.atspi.Registry`).
/// Works across GNOME, KDE Plasma, COSMIC, labwc, and any Wayland compositor without CLI tools.
pub fn enumerate_atspi_windows(
    src: &mut dyn AtspiSource,
    layout: &DisplayLayout,
    probe_exe: &dyn Fn(u32) -> String,
    probe_elevated: &dyn Fn(u32) -> bool,
) -> (Vec<WindowInfo>, HashMap<i64, ObjRef>) {
    let mut wins = Vec::new();
    let mut frame_refs = HashMap::new();
    let Ok(apps) = src.apps() else {
        return (wins, frame_refs);
    };
    let fallback_bounds = layout
        .displays
        .first()
        .map(|d| d.bounds)
        .unwrap_or(layout.virtual_bounds);

    for app_obj in apps {
        let Some(pid) = src.pid(&app_obj.bus) else {
            continue;
        };
        if pid == 0 {
            continue;
        }
        let app_info = src.info(&app_obj).ok();
        let app_name = app_info
            .as_ref()
            .map(|i| i.name.trim().to_string())
            .unwrap_or_default();
        let exe = probe_exe(pid);
        let class_name = if !app_name.is_empty() {
            app_name
        } else {
            exe.clone()
        };
        let Ok(children) = src.children(&app_obj) else {
            continue;
        };
        for child in children {
            let Ok(info) = src.info(&child) else {
                continue;
            };
            let role_l = info.role_name.to_ascii_lowercase();
            let is_top = matches!(
                role_l.as_str(),
                "frame" | "window" | "dialog" | "alert" | "file chooser"
            ) || matches!(info.role, 2 | 14 | 23 | 69);
            if !is_top {
                continue;
            }
            let showing = has_state(&info.states, state::SHOWING);
            let visible = has_state(&info.states, state::VISIBLE);
            let iconified = has_state(&info.states, state::ICONIFIED);
            if !showing && !visible && !iconified {
                continue;
            }
            let bounds = info
                .extents
                .and_then(|[x, y, w, h]| {
                    (w >= 24 && h >= 24).then_some(Rect {
                        x: x as f64,
                        y: y as f64,
                        width: w as f64,
                        height: h as f64,
                    })
                })
                .unwrap_or(fallback_bounds);
            let wid = synthetic_atspi_window_id(pid, &child.path);
            let is_focused =
                has_state(&info.states, state::ACTIVE) || has_state(&info.states, state::FOCUSED);
            let (cx, cy) = bounds.center();
            let disp = layout
                .displays
                .iter()
                .find(|d| {
                    cx >= d.bounds.x
                        && cx < d.bounds.x + d.bounds.width
                        && cy >= d.bounds.y
                        && cy < d.bounds.y + d.bounds.height
                })
                .or_else(|| layout.displays.first());
            let title = if !info.name.trim().is_empty() {
                info.name.clone()
            } else {
                class_name.clone()
            };
            frame_refs.insert(wid, child);
            wins.push(WindowInfo {
                window_id: wid,
                pid,
                title,
                class_name: class_name.clone(),
                bounds,
                is_focused,
                is_minimized: iconified,
                is_maximized: false,
                is_popup: matches!(role_l.as_str(), "dialog" | "alert") || matches!(info.role, 2 | 14),
                is_elevated: probe_elevated(pid),
                display_id: disp.map(|d| d.id.clone()),
                scale_factor: disp.map(|d| d.scale_factor).or(Some(1.0)),
            });
        }
    }
    wins.sort_by_key(|w| w.is_focused as u8);
    (wins, frame_refs)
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
        fn caret_rect(&mut self, o: &ObjRef) -> Option<Rect> {
            (o.path == "/edit").then_some(Rect {
                x: 42.0,
                y: 84.0,
                width: 2.0,
                height: 16.0,
            })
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

    #[test]
    fn enumerates_wayland_windows_via_atspi_and_maps_role_ids() {
        assert_eq!(role_name_from_id(43), "push button");
        assert_eq!(role_name_from_id(40), "password text");
        assert_eq!(role_name_from_id(23), "frame");
        assert_eq!(normalize_atspi_role(role_name_from_id(87), false), "Link");

        let mut bus = FakeAtspiBus::default();
        bus.pids.insert(":1.5".into(), 777);
        let active_frame = vec![
            (1 << state::ACTIVE) | (1 << state::SHOWING) | (1 << state::VISIBLE),
            0,
        ];
        bus.nodes.insert(
            obj(":1.5", "/root"),
            (
                AtspiNodeInfo {
                    role: 75,
                    role_name: "application".into(),
                    name: "firefox".into(),
                    states: vec![0, 0],
                    ..Default::default()
                },
                vec![obj(":1.5", "/frame0")],
                None,
                vec![],
            ),
        );
        bus.nodes.insert(
            obj(":1.5", "/frame0"),
            (
                AtspiNodeInfo {
                    role: 23,
                    role_name: "frame".into(),
                    name: "Waystone Docs - Mozilla Firefox".into(),
                    states: active_frame,
                    extents: Some([100, 80, 1280, 820]),
                    ..Default::default()
                },
                vec![],
                None,
                vec![],
            ),
        );
        let layout = DisplayLayout {
            displays: vec![crate::model::DisplayInfo {
                id: "display-1".into(),
                name: "DP-1".into(),
                index: 1,
                is_primary: true,
                bounds: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                },
                work_area: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                },
                dpi_x: 144,
                dpi_y: 144,
                scale_factor: 1.5,
            }],
            virtual_bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
        };
        let (wins, refs) = enumerate_atspi_windows(&mut bus, &layout, &|_| "firefox".into(), &|_| false);
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].pid, 777);
        assert_eq!(wins[0].title, "Waystone Docs - Mozilla Firefox");
        assert!(wins[0].is_focused);
        assert_eq!(wins[0].scale_factor, Some(1.5));
        assert!(refs.contains_key(&wins[0].window_id));

        // Verify caret_rect is captured on focused non-password Text elements.
        let focused_edit = vec![
            (1 << state::ENABLED)
                | (1 << state::SHOWING)
                | (1 << state::VISIBLE)
                | (1 << state::FOCUSED)
                | (1 << state::EDITABLE),
            0,
        ];
        bus.nodes.insert(
            obj(":1.5", "/edit"),
            (
                AtspiNodeInfo {
                    role: 19,
                    role_name: "entry".into(),
                    name: "Search".into(),
                    states: focused_edit,
                    interfaces: vec!["Accessible".into(), "Text".into(), "EditableText".into()],
                    extents: Some([20, 80, 200, 24]),
                    ..Default::default()
                },
                vec![],
                Some("hello".into()),
                vec![],
            ),
        );
        bus.nodes.get_mut(&obj(":1.5", "/frame0")).unwrap().1.push(obj(":1.5", "/edit"));
        let walked = walk_atspi_app(
            &mut bus,
            777,
            None,
            &|_| None,
            wins[0].window_id,
            wins[0].bounds,
            16,
            200,
            TextLimit::Default500,
        )
        .unwrap();
        assert_eq!(walked.focused_summary.as_deref(), Some("Edit \"Search\""));
        assert_eq!(
            walked.caret_rect,
            Some(Rect {
                x: 42.0,
                y: 84.0,
                width: 2.0,
                height: 16.0,
            })
        );
    }
}
