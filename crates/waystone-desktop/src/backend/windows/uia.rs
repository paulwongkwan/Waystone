use super::*;
pub(super) fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        50039 => "SemanticZoom",
        50040 => "AppBar",
        _ => "Unknown",
    }
}

pub(super) fn variant_bool(v: &VARIANT) -> bool {
    bool::try_from(v).unwrap_or(false)
}

pub(super) fn read_cached_rect(el: &IUIAutomationElement) -> Option<Rect> {
    let r = unsafe { el.CachedBoundingRectangle() }.ok()?;
    let w = (r.right - r.left) as f64;
    let h = (r.bottom - r.top) as f64;
    if w > 0.0 && h > 0.0 {
        Some(Rect {
            x: r.left as f64,
            y: r.top as f64,
            width: w,
            height: h,
        })
    } else {
        None
    }
}

pub(super) fn read_cached_runtime_id(el: &IUIAutomationElement) -> Vec<i32> {
    let Ok(var) = (unsafe { el.GetCachedPropertyValue(UIA_RuntimeIdPropertyId) }) else {
        return Vec::new();
    };
    // SAFETY: Read VT_I4 | VT_ARRAY SafeArray if present.
    unsafe {
        let raw = var.as_raw();
        let vt = raw.Anonymous.Anonymous.vt;
        if (vt & 0x2000) == 0 {
            return Vec::new();
        }
        let psa = raw.Anonymous.Anonymous.Anonymous.parray;
        if psa.is_null() {
            return Vec::new();
        }
        let psa_com = psa.cast::<windows::Win32::System::Com::SAFEARRAY>();
        let Ok(lbound) = windows::Win32::System::Ole::SafeArrayGetLBound(psa_com, 1) else {
            return Vec::new();
        };
        let Ok(ubound) = windows::Win32::System::Ole::SafeArrayGetUBound(psa_com, 1) else {
            return Vec::new();
        };
        if ubound < lbound {
            return Vec::new();
        }
        let mut out = Vec::with_capacity((ubound - lbound + 1) as usize);
        for i in lbound..=ubound {
            let mut val = 0i32;
            if windows::Win32::System::Ole::SafeArrayGetElement(
                psa_com,
                &i,
                (&mut val as *mut i32).cast::<c_void>(),
            )
            .is_ok()
            {
                out.push(val);
            }
        }
        out
    }
}

pub(super) fn read_cached_actions(el: &IUIAutomationElement) -> Vec<String> {
    let mut actions = Vec::new();
    let checks = [
        (UIA_IsInvokePatternAvailablePropertyId, "invoke"),
        (UIA_IsTogglePatternAvailablePropertyId, "toggle"),
        (UIA_IsSelectionItemPatternAvailablePropertyId, "select"),
        (UIA_IsExpandCollapsePatternAvailablePropertyId, "expand_collapse"),
        (UIA_IsValuePatternAvailablePropertyId, "set_value"),
        (UIA_IsRangeValuePatternAvailablePropertyId, "range_value"),
        (UIA_IsScrollPatternAvailablePropertyId, "scroll"),
        (UIA_IsScrollItemPatternAvailablePropertyId, "scroll_into_view"),
    ];
    for (prop, label) in checks {
        if let Ok(v) = unsafe { el.GetCachedPropertyValue(prop) } {
            if variant_bool(&v) {
                actions.push(label.to_string());
            }
        }
    }
    if !actions.iter().any(|a| matches!(a.as_str(), "invoke" | "toggle" | "select")) {
        if let Ok(v) = unsafe { el.GetCachedPropertyValue(UIA_IsLegacyIAccessiblePatternAvailablePropertyId) } {
            if variant_bool(&v) {
                actions.push("legacy_action".to_string());
            }
        }
    }
    actions
}

pub(super) fn read_cached_value(el: &IUIAutomationElement, is_password: bool, limit: TextLimit) -> Option<String> {
    if is_password {
        return Some("[REDACTED]".to_string());
    }
    let Ok(v) = (unsafe { el.GetCachedPropertyValue(UIA_ValueValuePropertyId) }) else {
        return None;
    };
    let s = BSTR::try_from(&v).ok()?.to_string();
    if s.is_empty() {
        None
    } else {
        Some(limit_text(&redact_secrets_in_text(&s), limit))
    }
}

pub(super) fn read_cached_toggle_state(
    el: &IUIAutomationElement,
    actions: &[String],
    role: &str,
) -> Option<String> {
    if !actions.iter().any(|a| a == "toggle") && !matches!(role, "CheckBox" | "RadioButton") {
        return None;
    }
    let Ok(v) = (unsafe { el.GetCachedPropertyValue(UIA_ToggleToggleStatePropertyId) }) else {
        return None;
    };
    let state_num = i32::try_from(&v).ok()?;
    match state_num {
        0 => Some("unchecked".to_string()),
        1 => Some("checked".to_string()),
        2 => Some("indeterminate".to_string()),
        _ => None,
    }
}

pub(super) fn read_cached_expand_state(
    el: &IUIAutomationElement,
    actions: &[String],
) -> Option<String> {
    if !actions.iter().any(|a| a == "expand_collapse") {
        return None;
    }
    let Ok(v) =
        (unsafe { el.GetCachedPropertyValue(UIA_ExpandCollapseExpandCollapseStatePropertyId) })
    else {
        return None;
    };
    let state_num = i32::try_from(&v).ok()?;
    if state_num == ExpandCollapseState_Collapsed.0 {
        Some("collapsed".to_string())
    } else if state_num == ExpandCollapseState_Expanded.0 {
        Some("expanded".to_string())
    } else if state_num == ExpandCollapseState_PartiallyExpanded.0 {
        Some("partially_expanded".to_string())
    } else {
        None
    }
}

pub(super) fn read_cached_is_selected(
    el: &IUIAutomationElement,
    actions: &[String],
) -> Option<bool> {
    if !actions.iter().any(|a| a == "select") {
        return None;
    }
    unsafe { el.GetCachedPropertyValue(UIA_SelectionItemIsSelectedPropertyId) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
}

pub(super) fn read_cached_is_read_only(
    el: &IUIAutomationElement,
    actions: &[String],
    role: &str,
) -> Option<bool> {
    if !actions.iter().any(|a| a == "set_value") && !matches!(role, "Edit" | "Document" | "ComboBox")
    {
        return None;
    }
    unsafe { el.GetCachedPropertyValue(UIA_ValueIsReadOnlyPropertyId) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
}

pub(super) fn element_record_from_cached_uia(
    el: &IUIAutomationElement,
    window_hwnd: i64,
    index: usize,
    text_limit: TextLimit,
) -> ElementRecord {
    let is_offscreen = unsafe { el.GetCachedPropertyValue(UIA_IsOffscreenPropertyId) }
        .ok()
        .map(|v| variant_bool(&v))
        .unwrap_or(false);
    let name_raw = unsafe { el.CachedName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let name = limit_text(&redact_secrets_in_text(&name_raw), text_limit);
    let ctrl_id = unsafe { el.CachedControlType() }.map(|c| c.0).unwrap_or(0);
    let role = control_type_name(ctrl_id).to_string();
    let automation_id = unsafe { el.CachedAutomationId() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let class_name = unsafe { el.CachedClassName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let is_enabled = unsafe { el.CachedIsEnabled() }
        .map(|b| b.as_bool())
        .unwrap_or(true);
    let is_focused = unsafe { el.CachedHasKeyboardFocus() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    let is_password = unsafe { el.CachedIsPassword() }
        .map(|b| b.as_bool())
        .unwrap_or(true);
    let native_hwnd = unsafe { el.CachedNativeWindowHandle() }
        .map(|h| h.0 as isize as i64)
        .unwrap_or(0);
    let bounds = read_cached_rect(el);
    let actions = if is_password {
        Vec::new()
    } else {
        read_cached_actions(el)
    };
    let value = read_cached_value(el, is_password, text_limit);
    let toggle_state = if is_password {
        None
    } else {
        read_cached_toggle_state(el, &actions, &role)
    };
    let expand_state = if is_password {
        None
    } else {
        read_cached_expand_state(el, &actions)
    };
    let is_selected = if is_password {
        None
    } else {
        read_cached_is_selected(el, &actions)
    };
    let is_read_only = if is_password {
        None
    } else {
        read_cached_is_read_only(el, &actions, &role)
    };
    let runtime_id = read_cached_runtime_id(el);
    let digest = name_digest(&name);
    let element_id = compute_logical_element_id(&role, &automation_id, &digest, 1);
    ElementRecord {
        index,
        element_id,
        runtime_id,
        automation_id,
        name,
        name_digest: digest,
        role,
        class_name,
        value,
        is_enabled,
        is_focused,
        is_password,
        toggle_state,
        expand_state,
        is_selected,
        is_read_only,
        is_offscreen,
        native_hwnd,
        window_hwnd,
        bounds,
        actions,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn walk_uia_tree(
    el: &IUIAutomationElement,
    req: &IUIAutomationCacheRequest,
    use_subtree_cache: bool,
    target_pid: u32,
    under_password: bool,
    interactive_only: bool,
    parent_name: &str,
    window_hwnd: i64,
    window_bounds: Rect,
    depth: usize,
    max_depth: usize,
    max_nodes: usize,
    text_limit: TextLimit,
    visited: &mut usize,
    id_counts: &mut HashMap<String, usize>,
    elements: &mut Vec<ElementRecord>,
    mut lines: Option<&mut Vec<String>>,
    truncated_by_nodes: &mut bool,
    truncated_by_depth: &mut bool,
) {
    if depth > max_depth {
        *truncated_by_depth = true;
        return;
    }
    if elements.len() >= max_nodes || *visited >= MAX_UIA_RAW_NODES {
        *truncated_by_nodes = true;
        return;
    }
    *visited += 1;

    if target_pid != 0 && depth > 0 {
        if let Ok(v) = unsafe { el.GetCachedPropertyValue(UIA_ProcessIdPropertyId) } {
            if let Ok(el_pid) = i32::try_from(&v) {
                if el_pid > 0 && (el_pid as u32) != target_pid {
                    return;
                }
            }
        }
    }

    let is_offscreen = unsafe { el.GetCachedPropertyValue(UIA_IsOffscreenPropertyId) }
        .ok()
        .map(|v| variant_bool(&v))
        .unwrap_or(false);

    let name_raw = unsafe { el.CachedName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let name = limit_text(&redact_secrets_in_text(&name_raw), text_limit);
    let ctrl_id = unsafe { el.CachedControlType() }
        .map(|c| c.0)
        .unwrap_or(0);
    let role = control_type_name(ctrl_id).to_string();
    let automation_id = unsafe { el.CachedAutomationId() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let class_name = unsafe { el.CachedClassName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    let is_enabled = unsafe { el.CachedIsEnabled() }
        .map(|b| b.as_bool())
        .unwrap_or(true);
    let is_focused = unsafe { el.CachedHasKeyboardFocus() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    // Fail-closed: if CachedIsPassword fails, treat as password so we never leak secrets.
    let is_password = under_password
        || unsafe { el.CachedIsPassword() }
            .map(|b| b.as_bool())
            .unwrap_or(true);
    let native_hwnd = unsafe { el.CachedNativeWindowHandle() }
        .map(|h| h.0 as isize as i64)
        .unwrap_or(0);
    let bounds = read_cached_rect(el);
    let actions = if is_password {
        Vec::new()
    } else {
        read_cached_actions(el)
    };
    let value = read_cached_value(el, is_password, text_limit);
    let toggle_state = if is_password {
        None
    } else {
        read_cached_toggle_state(el, &actions, &role)
    };
    let expand_state = if is_password {
        None
    } else {
        read_cached_expand_state(el, &actions)
    };
    let is_selected = if is_password {
        None
    } else {
        read_cached_is_selected(el, &actions)
    };
    let is_read_only = if is_password {
        None
    } else {
        read_cached_is_read_only(el, &actions, &role)
    };
    let runtime_id = read_cached_runtime_id(el);

    let is_container_role = matches!(
        role.as_str(),
        "Window" | "Pane" | "Group" | "Custom" | "Document" | "List" | "Table" | "Tree" | "Tab" | "ScrollBar"
    );
    if is_offscreen && depth > 0 && !is_container_role {
        return;
    }

    let prune = depth > 0
        && (is_offscreen
            || is_prunable_wrapper(&role, &name, value.as_deref(), &actions, is_focused)
            || is_redundant_child_text(
                &role,
                &name,
                value.as_deref(),
                &actions,
                is_focused,
                parent_name,
            )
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
        let index = elements.len() + 1;
        let digest = name_digest(&name);
        let base_key = format!("{role}\0{automation_id}\0{digest}");
        let occ = {
            let c = id_counts.entry(base_key).or_insert(0);
            *c += 1;
            *c
        };
        let element_id = compute_logical_element_id(&role, &automation_id, &digest, occ);
        let rec = ElementRecord {
            index,
            element_id,
            runtime_id,
            automation_id,
            name: name.clone(),
            name_digest: digest,
            role: role.clone(),
            class_name,
            value,
            is_enabled,
            is_focused,
            is_password,
            toggle_state,
            expand_state,
            is_selected,
            is_read_only,
            is_offscreen,
            native_hwnd,
            window_hwnd,
            bounds,
            actions,
        };
        if let Some(ref mut out_lines) = lines {
            out_lines.push(format_element_line(depth, &rec, window_bounds));
        }
        elements.push(rec);
        depth + 1
    };

    if is_password
        || matches!(
            role.as_str(),
            "Text" | "Separator" | "Image" | "Thumb" | "ProgressBar" | "ScrollBar"
        )
        || (!use_subtree_cache
            && matches!(role.as_str(), "CheckBox" | "RadioButton" | "Slider" | "Edit"))
    {
        return;
    }

    let children_res = if use_subtree_cache || depth == 0 {
        unsafe { el.GetCachedChildren() }
    } else {
        unsafe { el.BuildUpdatedCache(req) }.and_then(|c| unsafe { c.GetCachedChildren() })
    };

    if let Ok(children) = children_res {
        let count = unsafe { children.Length() }.unwrap_or(0);
        if count > 0 && child_depth > max_depth {
            *truncated_by_depth = true;
            return;
        }
        for i in 0..count {
            if elements.len() >= max_nodes || *visited >= MAX_UIA_RAW_NODES {
                *truncated_by_nodes = true;
                break;
            }
            if let Ok(child) = unsafe { children.GetElement(i) } {
                walk_uia_tree(
                    &child,
                    req,
                    use_subtree_cache,
                    target_pid,
                    is_password,
                    interactive_only,
                    &next_parent_name,
                    window_hwnd,
                    window_bounds,
                    child_depth,
                    max_depth,
                    max_nodes,
                    text_limit,
                    visited,
                    id_counts,
                    elements,
                    lines.as_deref_mut(),
                    truncated_by_nodes,
                    truncated_by_depth,
                );
            }
        }
    }
}

pub(super) fn read_focus_and_selection(
    uia: &IUIAutomation,
    target_pid: u32,
    limit: TextLimit,
) -> (Option<String>, Option<String>) {
    let Ok(focused) = (unsafe { uia.GetFocusedElement() }) else {
        return (None, None);
    };
    let f_pid = unsafe { focused.CurrentProcessId() }.unwrap_or(0) as u32;
    if f_pid != target_pid {
        return (None, None);
    }
    let is_pw = unsafe { focused.CurrentIsPassword() }
        .map(|b| b.as_bool())
        .unwrap_or(true);
    let ctrl = unsafe { focused.CurrentControlType() }
        .map(|c| control_type_name(c.0))
        .unwrap_or("Control");
    let fname = if is_pw {
        String::new()
    } else {
        unsafe { focused.CurrentName() }
            .map(|b| redact_secrets_in_text(&b.to_string()).into_owned())
            .unwrap_or_default()
    };
    let focus_str = if fname.is_empty() {
        Some(ctrl.to_string())
    } else {
        Some(format!("{ctrl} \"{}\"", limit_text(&fname, limit)))
    };

    let selected = if is_pw {
        None
    } else if let Ok(tp) = unsafe { focused.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) } {
        if let Ok(ranges) = unsafe { tp.GetSelection() } {
            let count = unsafe { ranges.Length() }.unwrap_or(0);
            if count > 0 {
                if let Ok(r0) = unsafe { ranges.GetElement(0) } {
                    unsafe { r0.GetText(512) }
                        .ok()
                        .map(|b| {
                            let raw = b.to_string();
                            let scrubbed = redact_secrets_in_text(&raw);
                            limit_text(&scrubbed, limit)
                        })
                        .filter(|s| !s.is_empty())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    (focus_str, selected)
}

pub fn query_elements(
    params: &QueryParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<QueryResult, DesktopError> {
    let _com = ComGuard::init()?;
    let win = resolve_target_window(&params.app, params.window_id)?;
    assert_window_responds(win.hwnd, &params.app)?;
    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(&win.exe_stem, &win.title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Inspection blocked for sensitive credential/security application.",
        ));
    }
    safety::check_app_scope(&win.exe_stem, &win.title, &cfg.allowed_apps)?;

    let use_subtree = !is_chromium_window(&win.exe_stem, &win.class_name);
    let (uia, req) = if use_subtree {
        create_uia_and_subtree_cache()?
    } else {
        create_uia_and_cache()?
    };
    let root = unsafe { uia.ElementFromHandleBuildCache(win.uia_hwnd, &req) }.map_err(|e| {
        DesktopError::state_unavailable(format!("ElementFromHandleBuildCache failed: {e}"))
    })?;

    let mut all_elements = Vec::new();
    let mut visited = 0usize;
    let mut walk_truncated_nodes = false;
    let mut walk_truncated_depth = false;
    let mut id_counts: HashMap<String, usize> = HashMap::new();
    let uia_wid = hwnd_to_i64(win.uia_hwnd);
    walk_uia_tree(
        &root,
        &req,
        use_subtree,
        win.pid,
        false,
        false,
        "",
        uia_wid,
        win.bounds,
        0,
        64,
        2500,
        TextLimit::Default500,
        &mut visited,
        &mut id_counts,
        &mut all_elements,
        None,
        &mut walk_truncated_nodes,
        &mut walk_truncated_depth,
    );

    if !walk_truncated_nodes
        && !walk_truncated_depth
        && is_chromium_window(&win.exe_stem, &win.class_name)
        && !all_elements.iter().any(|e| e.role == "Document")
    {
        warm_chromium_accessibility(win.hwnd);
        for delay_ms in [120u64, 180, 250] {
            std::thread::sleep(Duration::from_millis(delay_ms));
            if let Ok(retry_root) = unsafe { uia.ElementFromHandleBuildCache(win.uia_hwnd, &req) } {
                all_elements.clear();
                id_counts.clear();
                visited = 0;
                walk_truncated_nodes = false;
                walk_truncated_depth = false;
                walk_uia_tree(
                    &retry_root,
                    &req,
                    use_subtree,
                    win.pid,
                    false,
                    false,
                    "",
                    uia_wid,
                    win.bounds,
                    0,
                    64,
                    2500,
                    TextLimit::Default500,
                    &mut visited,
                    &mut id_counts,
                    &mut all_elements,
                    None,
                    &mut walk_truncated_nodes,
                    &mut walk_truncated_depth,
                );
                if all_elements.iter().any(|e| e.role == "Document")
                    || walk_truncated_nodes
                    || walk_truncated_depth
                {
                    break;
                }
            }
        }
    }

    let text_q = params.text.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let role_q = params.role.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let auto_q = params
        .automation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut matches = Vec::new();
    let mut truncated = false;
    for rec in &all_elements {
        if let Some(rq) = role_q {
            if !rec.role.eq_ignore_ascii_case(rq) {
                continue;
            }
        }
        if let Some(aq) = auto_q {
            if !rec.automation_id.eq_ignore_ascii_case(aq) {
                continue;
            }
        }
        if let Some(tq) = text_q {
            let hit = if params.exact {
                rec.name == tq || rec.value.as_deref() == Some(tq)
            } else {
                let tql = tq.to_ascii_lowercase();
                rec.name.to_ascii_lowercase().contains(&tql)
                    || rec
                        .value
                        .as_deref()
                        .map(|v| v.to_ascii_lowercase().contains(&tql))
                        .unwrap_or(false)
            };
            if !hit {
                continue;
            }
        }
        if matches.len() >= params.limit {
            truncated = true;
            break;
        }
        // Preserve original full-tree element `index` so `query_elements` and `get_app_state` share one index namespace.
        matches.push(rec.clone());
    }

    let app_display = if !win.exe_stem.is_empty() {
        win.exe_stem.clone()
    } else {
        params.app.clone()
    };

    session.put_ax_snapshot(CachedAppState {
        app_key: SessionStore::normalize_key(&params.app),
        app_name: app_display.clone(),
        pid: win.pid,
        window_id: hwnd_to_i64(win.hwnd),
        window_bounds: win.bounds,
        image_meta: None,
        elements: Arc::new(all_elements),
        tree_hash: 0,
        ax_valid: true,
        updated_at: Instant::now(),
        process_start_time: win.process_start_time,
        last_unverified_action_sig: None,
    });

    Ok(QueryResult {
        app_name: app_display,
        pid: win.pid,
        window_id: hwnd_to_i64(win.hwnd),
        window_bounds: win.bounds,
        matches,
        visited_nodes: visited,
        truncated,
    })
}

pub(super) fn matches_live_element_record(el: &IUIAutomationElement, record: &ElementRecord) -> bool {
    let rid = read_cached_runtime_id(el);
    if !record.runtime_id.is_empty() && rid == record.runtime_id {
        return true;
    }
    let ctrl = unsafe { el.CachedControlType() }
        .map(|c| control_type_name(c.0))
        .unwrap_or("");
    if ctrl != record.role {
        return false;
    }
    let aid = unsafe { el.CachedAutomationId() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    if !record.automation_id.is_empty() && aid == record.automation_id {
        return true;
    }
    let name = unsafe { el.CachedName() }
        .map(|b| b.to_string())
        .unwrap_or_default();
    !record.name_digest.is_empty() && name_digest(&name) == record.name_digest
}

pub(super) fn find_live_element(
    uia: &IUIAutomation,
    req: &IUIAutomationCacheRequest,
    record: &ElementRecord,
) -> Result<IUIAutomationElement, DesktopError> {
    let hwnd = i64_to_hwnd(record.window_hwnd);
    if !unsafe { IsWindow(hwnd) }.as_bool() {
        return Err(DesktopError::stale(
            "Observed window is no longer open; call `get_app_state` again.",
        ));
    }

    // Fast path 1: O(1) direct native HWND lookup when element owns a distinct child HWND.
    if record.native_hwnd != 0 && record.native_hwnd != record.window_hwnd {
        let nhwnd = i64_to_hwnd(record.native_hwnd);
        if unsafe { IsWindow(nhwnd) }.as_bool() {
            if let Ok(el) = unsafe { uia.ElementFromHandleBuildCache(nhwnd, req) } {
                if matches_live_element_record(&el, record) {
                    return Ok(el);
                }
            }
        }
    }

    // Fast path 2: O(1) hit-test at cached bounds center (+ up to 3 ControlView parents).
    if let Some(b) = record.bounds {
        if b.width > 1.0 && b.height > 1.0 {
            let pt = POINT {
                x: (b.x + b.width * 0.5).round() as i32,
                y: (b.y + b.height * 0.5).round() as i32,
            };
            if let Ok(hit) = unsafe { uia.ElementFromPointBuildCache(pt, req) } {
                if matches_live_element_record(&hit, record) {
                    return Ok(hit);
                }
                if let Ok(walker) = unsafe { uia.ControlViewWalker() } {
                    let mut cur = hit;
                    for _ in 0..3 {
                        let Ok(parent) = (unsafe { walker.GetParentElementBuildCache(&cur, req) }) else {
                            break;
                        };
                        if matches_live_element_record(&parent, record) {
                            return Ok(parent);
                        }
                        cur = parent;
                    }
                }
            }
        }
    }

    let root = unsafe { uia.ElementFromHandleBuildCache(hwnd, req) }.map_err(|_| {
        DesktopError::stale("Could not re-acquire observed window; call `get_app_state` again.")
    })?;

    // Fast path 3: UIA-native AutomationId descendant lookup.
    if !record.automation_id.is_empty() {
        let val = VARIANT::from(record.automation_id.as_str());
        if let Ok(cond) = unsafe { uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &val) } {
            if let Ok(found) = unsafe { root.FindFirstBuildCache(TreeScope_Descendants, &cond, req) } {
                if matches_live_element_record(&found, record) {
                    return Ok(found);
                }
            }
        }
    }

    let mut stack = vec![root];
    let mut visited = 0usize;
    let mut best_fallback: Option<IUIAutomationElement> = None;
    let mut unnamed_fallback: Option<IUIAutomationElement> = None;
    let mut unnamed_seen = 0usize;
    let wants_unnamed = record.automation_id.is_empty() && record.name_digest.is_empty();
    let target_unnamed_occ = record
        .element_id
        .rsplit_once('#')
        .and_then(|(_, n)| n.parse::<usize>().ok())
        .unwrap_or(1);

    while let Some(el) = stack.pop() {
        if visited >= MAX_UIA_RAW_NODES {
            break;
        }
        visited += 1;

        let rid = read_cached_runtime_id(&el);
        if !record.runtime_id.is_empty() && rid == record.runtime_id {
            return Ok(el);
        }

        let ctrl = unsafe { el.CachedControlType() }
            .map(|c| control_type_name(c.0))
            .unwrap_or("");
        let aid = unsafe { el.CachedAutomationId() }
            .map(|b| b.to_string())
            .unwrap_or_default();
        let name = unsafe { el.CachedName() }
            .map(|b| b.to_string())
            .unwrap_or_default();

        if best_fallback.is_none() {
            let role_ok = ctrl == record.role;
            let aid_ok = !record.automation_id.is_empty() && aid == record.automation_id;
            let name_ok = !record.name_digest.is_empty() && name_digest(&name) == record.name_digest;
            if role_ok && (aid_ok || name_ok) {
                best_fallback = Some(el.clone());
            } else if wants_unnamed && role_ok && aid.is_empty() && name.is_empty() {
                unnamed_seen += 1;
                if unnamed_seen == target_unnamed_occ {
                    unnamed_fallback = Some(el.clone());
                }
            }
        }

        if let Ok(children) = unsafe { el.GetCachedChildren() } {
            let count = unsafe { children.Length() }.unwrap_or(0);
            for i in (0..count).rev() {
                if let Ok(c) = unsafe { children.GetElement(i) } {
                    if let Ok(cc) = unsafe { c.BuildUpdatedCache(req) } {
                        stack.push(cc);
                    }
                }
            }
        }
    }

    best_fallback.or(unnamed_fallback).ok_or_else(|| {
        DesktopError::stale(format!(
            "Element [{}] ({} \"{}\") is no longer present; call `get_app_state` again.",
            record.index, record.role, record.name
        ))
    })
}

pub(super) fn capture_live_tree_hash(hwnd: HWND, bounds: Rect) -> Option<u64> {
    let (uia, req) = create_uia_and_subtree_cache().ok()?;
    let root = unsafe { uia.ElementFromHandleBuildCache(hwnd, &req) }.ok()?;
    let mut elements = Vec::new();
    let mut lines = Vec::new();
    let mut visited = 0usize;
    let mut id_counts = HashMap::new();
    let mut tn = false;
    let mut td = false;
    walk_uia_tree(
        &root,
        &req,
        true,
        0,
        false,
        false,
        "",
        hwnd_to_i64(hwnd),
        bounds,
        0,
        64,
        1200,
        TextLimit::Default500,
        &mut visited,
        &mut id_counts,
        &mut elements,
        Some(&mut lines),
        &mut tn,
        &mut td,
    );
    Some(hash_tree_text(&lines.join("\n")))
}

pub(super) fn fast_pre_action_hash(
    session: &SessionStore,
    window_id: i64,
    uia_hwnd: HWND,
    bounds: Rect,
) -> Option<u64> {
    session
        .get_fresh_tree_hash(window_id, Duration::from_millis(1500))
        .or_else(|| capture_live_tree_hash(uia_hwnd, bounds))
}

#[inline]
pub(super) fn post_action_pause(cfg: &DesktopConfig, ms: u64) {
    if !cfg.skip_post_sleep {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// O(1) hit-test at `(x, y)` (resolved via `coord_space`) returning the live UIA element under
/// that point plus whether another window/application currently occludes the target window.
pub fn element_at_point(
    params: &ElementAtPointParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<ElementAtPointResult, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;

    let target_win = if params.window_id.is_some()
        || params
            .app
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
    {
        let app_q = params.app.as_deref().unwrap_or("");
        let w = resolve_target_window(app_q, params.window_id)?;
        if cfg.safety_mode.is_active()
            && safety::is_sensitive_app_denylist(&w.exe_stem, &w.title, &cfg.sensitive_app_denylist)
        {
            return Err(DesktopError::perm_denied(
                "[SafetyGate] Inspection blocked for sensitive credential/security application.",
            ));
        }
        safety::check_app_scope(&w.exe_stem, &w.title, &cfg.allowed_apps)?;
        Some(w)
    } else {
        None
    };

    let (sx, sy) = match target_win.as_ref() {
        Some(w) => {
            let wid = hwnd_to_i64(w.hwnd);
            let cached_meta = params
                .screenshot_id
                .as_deref()
                .and_then(|sid| session.get_screenshot(sid))
                .and_then(|c| c.image_meta)
                .or_else(|| session.get_by_window_id(wid).and_then(|c| c.image_meta));
            resolve_point_to_screen(
                params.x,
                params.y,
                params.coord_space,
                params.screenshot_id.as_deref(),
                w.bounds,
                cached_meta.as_deref(),
            )?
        }
        None => {
            if params.coord_space == CoordSpace::Screen {
                if !params.x.is_finite() || !params.y.is_finite() {
                    return Err(DesktopError::invalid_args(
                        "Coordinates `x` and `y` must be finite numbers",
                    ));
                }
                (params.x, params.y)
            } else {
                let layout = list_displays()?;
                let cached_meta = params
                    .screenshot_id
                    .as_deref()
                    .and_then(|sid| session.get_screen_screenshot(sid))
                    .map(|c| c.image_meta);
                resolve_point_to_screen(
                    params.x,
                    params.y,
                    params.coord_space,
                    params.screenshot_id.as_deref(),
                    layout.virtual_bounds,
                    cached_meta.as_deref(),
                )?
            }
        }
    };

    let pt = POINT {
        x: sx.round() as i32,
        y: sy.round() as i32,
    };
    let hit_hwnd = unsafe { WindowFromPoint(pt) };
    let root_hit_hwnd = if !hit_hwnd.0.is_null() {
        let anc = unsafe { GetAncestor(hit_hwnd, GA_ROOT) };
        if !anc.0.is_null() {
            anc
        } else {
            hit_hwnd
        }
    } else {
        hit_hwnd
    };
    let mut hit_pid = 0u32;
    if !root_hit_hwnd.0.is_null() {
        unsafe { GetWindowThreadProcessId(root_hit_hwnd, Some(&mut hit_pid)) };
    }
    let hit_title = if !root_hit_hwnd.0.is_null() {
        redact_secrets_in_text(&get_window_text_str(root_hit_hwnd)).into_owned()
    } else {
        String::new()
    };
    let (_, hit_exe_stem, _, _) = get_process_meta(hit_pid);

    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(&hit_exe_stem, &hit_title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Hit-test blocked over sensitive credential/security application.",
        ));
    }
    if target_win.is_none() && hit_pid != 0 {
        safety::check_app_scope(&hit_exe_stem, &hit_title, &cfg.allowed_apps)?;
    }

    let (is_occluded, occluding_window_title, occluding_pid) = match target_win.as_ref() {
        Some(w) if !root_hit_hwnd.0.is_null() && root_hit_hwnd != w.hwnd && hit_pid != w.pid => (
            true,
            (!hit_title.is_empty()).then_some(hit_title.clone()),
            (hit_pid != 0).then_some(hit_pid),
        ),
        _ => (false, None, None),
    };

    let (uia, req) = create_uia_and_cache()?;
    let wid = if !root_hit_hwnd.0.is_null() {
        Some(hwnd_to_i64(root_hit_hwnd))
    } else {
        target_win.as_ref().map(|w| hwnd_to_i64(w.hwnd))
    };
    let mut element = unsafe { uia.ElementFromPointBuildCache(pt, &req) }
        .ok()
        .map(|el| element_record_from_cached_uia(&el, wid.unwrap_or(0), 0, TextLimit::Default500));

    // Reconcile against SessionStore so the returned element carries its cached index/element_id if known.
    if let (Some(ref mut rec), Some(w_id)) = (&mut element, wid) {
        if let Some(cached) = session.get_by_window_id(w_id) {
            if let Some(matched) = cached.elements.iter().find(|e| {
                (!rec.runtime_id.is_empty() && e.runtime_id == rec.runtime_id)
                    || (e.role == rec.role
                        && ((!rec.automation_id.is_empty() && e.automation_id == rec.automation_id)
                            || (!rec.name_digest.is_empty() && e.name_digest == rec.name_digest)))
            }) {
                rec.index = matched.index;
                rec.element_id = matched.element_id.clone();
            }
        }
    }

    Ok(ElementAtPointResult {
        screen_x: sx,
        screen_y: sy,
        window_id: wid,
        pid: (hit_pid != 0)
            .then_some(hit_pid)
            .or_else(|| target_win.as_ref().map(|w| w.pid)),
        app_name: (!hit_exe_stem.is_empty())
            .then_some(hit_exe_stem)
            .or_else(|| target_win.as_ref().map(|w| w.exe_stem.clone())),
        is_occluded,
        occluding_window_title,
        occluding_pid,
        element,
    })
}

/// O(1) lookup of the currently keyboard-focused UIA control, caret rect, and text selection.
pub fn get_focused_element(
    params: &FocusedElementParams,
    cfg: &DesktopConfig,
    session: &SessionStore,
) -> Result<FocusedElementResult, DesktopError> {
    ensure_per_monitor_dpi_aware();
    let _com = ComGuard::init()?;

    let filter_win = if params.window_id.is_some()
        || params
            .app
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
    {
        let app_q = params.app.as_deref().unwrap_or("");
        let w = resolve_target_window(app_q, params.window_id)?;
        if cfg.safety_mode.is_active()
            && safety::is_sensitive_app_denylist(&w.exe_stem, &w.title, &cfg.sensitive_app_denylist)
        {
            return Err(DesktopError::perm_denied(
                "[SafetyGate] Inspection blocked for sensitive credential/security application.",
            ));
        }
        safety::check_app_scope(&w.exe_stem, &w.title, &cfg.allowed_apps)?;
        Some(w)
    } else {
        None
    };

    let (uia, req) = create_uia_and_cache()?;
    let Ok(focused) = (unsafe { uia.GetFocusedElementBuildCache(&req) }) else {
        return Ok(FocusedElementResult {
            app_name: filter_win.as_ref().map(|w| w.exe_stem.clone()),
            pid: filter_win.as_ref().map(|w| w.pid),
            window_id: filter_win.as_ref().map(|w| hwnd_to_i64(w.hwnd)),
            element: None,
            selected_text: None,
            caret_rect: None,
        });
    };

    let f_pid = unsafe { focused.GetCachedPropertyValue(UIA_ProcessIdPropertyId) }
        .ok()
        .and_then(|v| i32::try_from(&v).ok())
        .unwrap_or(0) as u32;
    if let Some(ref fw) = filter_win {
        if f_pid != 0 && f_pid != fw.pid {
            return Ok(FocusedElementResult {
                app_name: Some(fw.exe_stem.clone()),
                pid: Some(fw.pid),
                window_id: Some(hwnd_to_i64(fw.hwnd)),
                element: None,
                selected_text: None,
                caret_rect: None,
            });
        }
    }

    let fg = unsafe { GetForegroundWindow() };
    let win_hwnd = filter_win
        .as_ref()
        .map(|w| w.hwnd)
        .unwrap_or(fg);
    let wid = (!win_hwnd.0.is_null()).then(|| hwnd_to_i64(win_hwnd));
    let win_title = if !win_hwnd.0.is_null() {
        get_window_text_str(win_hwnd)
    } else {
        String::new()
    };
    let (_, exe_stem, _, _) = get_process_meta(f_pid);

    if cfg.safety_mode.is_active()
        && safety::is_sensitive_app_denylist(&exe_stem, &win_title, &cfg.sensitive_app_denylist)
    {
        return Err(DesktopError::perm_denied(
            "[SafetyGate] Focused-element inspection blocked for sensitive credential/security application.",
        ));
    }
    if filter_win.is_none() && f_pid != 0 {
        safety::check_app_scope(&exe_stem, &win_title, &cfg.allowed_apps)?;
    }

    let mut rec = element_record_from_cached_uia(&focused, wid.unwrap_or(0), 0, TextLimit::Default500);
    rec.is_focused = true;
    if let Some(w_id) = wid {
        if let Some(cached) = session.get_by_window_id(w_id) {
            if let Some(matched) = cached.elements.iter().find(|e| {
                (!rec.runtime_id.is_empty() && e.runtime_id == rec.runtime_id)
                    || (e.role == rec.role
                        && ((!rec.automation_id.is_empty() && e.automation_id == rec.automation_id)
                            || (!rec.name_digest.is_empty() && e.name_digest == rec.name_digest)))
            }) {
                rec.index = matched.index;
                rec.element_id = matched.element_id.clone();
            }
        }
    }

    let (_, selected_text) = if f_pid != 0 {
        read_focus_and_selection(&uia, f_pid, TextLimit::Default500)
    } else {
        (None, None)
    };
    let mut gti = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let tid = if !win_hwnd.0.is_null() {
        unsafe { GetWindowThreadProcessId(win_hwnd, None) }
    } else {
        0
    };
    let caret_rect = if tid != 0
        && unsafe { GetGUIThreadInfo(tid, &mut gti) }.is_ok()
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

    Ok(FocusedElementResult {
        app_name: (!exe_stem.is_empty())
            .then_some(exe_stem)
            .or_else(|| filter_win.as_ref().map(|w| w.exe_stem.clone())),
        pid: (f_pid != 0)
            .then_some(f_pid)
            .or_else(|| filter_win.as_ref().map(|w| w.pid)),
        window_id: wid,
        element: Some(rec),
        selected_text,
        caret_rect,
    })
}

