use waystone_mcp::gateway::{ApprovalDecision, ApprovalEvent, PendingApprovalRequest};

use crate::gui::ctx::GuiContext;
use crate::gui::{ApprovalRow, WaystoneWindow};
use crate::platform::restore_and_focus_window;

fn approval_row_from(req: PendingApprovalRequest) -> ApprovalRow {
    ApprovalRow {
        id: req.id.into(),
        plugin: req.plugin_id.into(),
        tool: req.tool_name.into(),
        reason: "Interactive approval required before running tool.".into(),
        args_preview: req.args_preview.into(),
    }
}

fn show_approval_in_ui(ui_weak: &slint::Weak<WaystoneWindow>, req: PendingApprovalRequest) {
    let ui_w = ui_weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(w) = ui_w.upgrade() {
            if w.get_approval_modal_open() {
                return;
            }
            w.set_pending_approval(approval_row_from(req));
            w.set_approval_modal_open(true);
            restore_and_focus_window(&ui_w);
        }
    });
}

pub fn wire_approval_callbacks(w: &WaystoneWindow, ctx: GuiContext) {
    // Subscribe to interactive tool approval events from McpGateway.
    if let Some(mut rx) = ctx.gateway.approval_broker().subscribe() {
        let ui_weak = ctx.ui_weak.clone();
        let gw = ctx.gateway.clone();
        ctx.rt.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ApprovalEvent::Requested(req)) => {
                        show_approval_in_ui(&ui_weak, req);
                    }
                    Ok(ApprovalEvent::Expired { id }) => {
                        let ui_w = ui_weak.clone();
                        let gw_ui = gw.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = ui_w.upgrade() {
                                if w.get_pending_approval().id.as_str() == id.as_str() {
                                    if let Some(req) = gw_ui.approval_broker().next_pending() {
                                        w.set_pending_approval(approval_row_from(req));
                                        w.set_approval_modal_open(true);
                                    } else {
                                        w.set_approval_modal_open(false);
                                    }
                                }
                            }
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let ui_w = ui_weak.clone();
                        let gw_ui = gw.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = ui_w.upgrade() {
                                match gw_ui.approval_broker().next_pending() {
                                    Some(req) => {
                                        if !w.get_approval_modal_open() {
                                            w.set_pending_approval(approval_row_from(req));
                                            w.set_approval_modal_open(true);
                                            restore_and_focus_window(&ui_w);
                                        }
                                    }
                                    None => {
                                        w.set_approval_modal_open(false);
                                    }
                                }
                            }
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    w.on_resolve_approval(move |id, decision_str| {
        let decision = match decision_str.as_str() {
            "once" => ApprovalDecision::AllowOnce,
            "session" => ApprovalDecision::AllowSession,
            _ => ApprovalDecision::Deny,
        };
        ctx.gateway.approval_broker().resolve(id.as_str(), decision);
        let ui_w = ctx.ui_weak.clone();
        let gw_ui = ctx.gateway.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = ui_w.upgrade() {
                if let Some(next) = gw_ui.approval_broker().next_pending() {
                    w.set_pending_approval(approval_row_from(next));
                    w.set_approval_modal_open(true);
                } else {
                    w.set_approval_modal_open(false);
                }
            }
        });
    });
}
