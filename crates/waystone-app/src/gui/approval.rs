use waystone_mcp::gateway::ApprovalDecision;

use crate::gui::ctx::GuiContext;
use crate::gui::{ApprovalRow, WaystoneWindow};

pub fn wire_approval_callbacks(w: &WaystoneWindow, ctx: GuiContext) {
    // Subscribe to interactive tool approval events from McpGateway.
    if let Some(mut rx) = ctx.gateway.approval_broker().subscribe() {
        let ui_weak = ctx.ui_weak.clone();
        let gw = ctx.gateway.clone();
        ctx.rt.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(req) => {
                        let ui_w = ui_weak.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = ui_w.upgrade() {
                                w.set_pending_approval(ApprovalRow {
                                    id: req.id.into(),
                                    plugin: req.plugin_id.into(),
                                    tool: req.tool_name.into(),
                                    reason: "Interactive approval required before running tool."
                                        .into(),
                                    args_preview: req.args_preview.into(),
                                });
                                w.set_approval_modal_open(true);
                            }
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(req) = gw.approval_broker().next_pending() {
                            let ui_w = ui_weak.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = ui_w.upgrade() {
                                    w.set_pending_approval(ApprovalRow {
                                        id: req.id.into(),
                                        plugin: req.plugin_id.into(),
                                        tool: req.tool_name.into(),
                                        reason:
                                            "Interactive approval required before running tool."
                                                .into(),
                                        args_preview: req.args_preview.into(),
                                    });
                                    w.set_approval_modal_open(true);
                                }
                            });
                        }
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
        if let Some(next) = ctx.gateway.approval_broker().next_pending() {
            let ui_w = ctx.ui_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui_w.upgrade() {
                    w.set_pending_approval(ApprovalRow {
                        id: next.id.into(),
                        plugin: next.plugin_id.into(),
                        tool: next.tool_name.into(),
                        reason: "Interactive approval required before running tool.".into(),
                        args_preview: next.args_preview.into(),
                    });
                    w.set_approval_modal_open(true);
                }
            });
        } else {
            let ui_w = ctx.ui_weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui_w.upgrade() {
                    w.set_approval_modal_open(false);
                }
            });
        }
    });
}
