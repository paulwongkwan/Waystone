use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApprovalRequest {
    pub id: String,
    pub plugin_id: String,
    pub tool_name: String,
    pub args_preview: String,
}

#[derive(Default)]
pub struct ApprovalBroker {
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, (PendingApprovalRequest, oneshot::Sender<ApprovalDecision>)>>,
    queue: Mutex<VecDeque<PendingApprovalRequest>>,
    session_allowed: Mutex<HashSet<String>>,
    events: Option<broadcast::Sender<PendingApprovalRequest>>,
}

impl ApprovalBroker {
    pub fn new() -> (Self, broadcast::Receiver<PendingApprovalRequest>) {
        let (tx, rx) = broadcast::channel(32);
        (
            Self {
                next_id: AtomicU64::new(1),
                pending: Mutex::new(HashMap::new()),
                queue: Mutex::new(VecDeque::new()),
                session_allowed: Mutex::new(HashSet::new()),
                events: Some(tx),
            },
            rx,
        )
    }

    pub fn subscribe(&self) -> Option<broadcast::Receiver<PendingApprovalRequest>> {
        self.events.as_ref().map(|tx| tx.subscribe())
    }

    pub fn has_ui_subscriber(&self) -> bool {
        self.events
            .as_ref()
            .is_some_and(|tx| tx.receiver_count() > 0)
    }

    pub fn next_pending(&self) -> Option<PendingApprovalRequest> {
        self.queue.lock().ok()?.front().cloned()
    }

    pub fn is_session_allowed(&self, qualified_tool: &str) -> bool {
        self.session_allowed
            .lock()
            .ok()
            .is_some_and(|s| s.contains(qualified_tool))
    }

    pub async fn request_approval(
        &self,
        plugin_id: &str,
        tool_name: &str,
        args_preview: String,
    ) -> Result<ApprovalDecision, String> {
        let qualified = format!("{plugin_id}__{tool_name}");
        if self.is_session_allowed(&qualified) {
            return Ok(ApprovalDecision::AllowSession);
        }
        if !self.has_ui_subscriber() {
            return Err(format!(
                "Tool `{qualified}` requires interactive human approval, but no GUI approval handler is attached."
            ));
        }

        let id = format!("apr_{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let req = PendingApprovalRequest {
            id: id.clone(),
            plugin_id: plugin_id.to_string(),
            tool_name: tool_name.to_string(),
            args_preview,
        };
        let (tx, rx) = oneshot::channel();
        {
            if let Ok(mut map) = self.pending.lock() {
                map.insert(id.clone(), (req.clone(), tx));
            }
            if let Ok(mut q) = self.queue.lock() {
                q.push_back(req.clone());
            }
        }
        if let Some(ref events) = self.events {
            let _ = events.send(req);
        }

        match tokio::time::timeout(std::time::Duration::from_secs(120), rx).await {
            Ok(Ok(decision)) => {
                if decision == ApprovalDecision::AllowSession {
                    if let Ok(mut s) = self.session_allowed.lock() {
                        s.insert(qualified);
                    }
                }
                Ok(decision)
            }
            _ => {
                if let Ok(mut map) = self.pending.lock() {
                    map.remove(&id);
                }
                if let Ok(mut q) = self.queue.lock() {
                    q.retain(|r| r.id != id);
                }
                Err(format!("Approval request for `{qualified}` timed out or was cancelled."))
            }
        }
    }

    pub fn resolve(&self, id: &str, decision: ApprovalDecision) -> bool {
        if let Ok(mut q) = self.queue.lock() {
            q.retain(|r| r.id != id);
        }
        if let Ok(mut map) = self.pending.lock() {
            if let Some((req, tx)) = map.remove(id) {
                if decision == ApprovalDecision::AllowSession {
                    if let Ok(mut s) = self.session_allowed.lock() {
                        s.insert(format!("{}__{}", req.plugin_id, req.tool_name));
                    }
                }
                let _ = tx.send(decision);
                return true;
            }
        }
        false
    }
}

/// Lightweight atomic gateway telemetry exposed on `/health` and `/api/metrics`.
#[derive(Default)]
pub struct GatewayMetrics {
    pub rpc_requests: AtomicU64,
    pub tool_calls: AtomicU64,
    pub tool_errors: AtomicU64,
    pub code_mode_runs: AtomicU64,
    pub read_cache_hits: AtomicU64,
    pub search_queries: AtomicU64,
}

impl GatewayMetrics {
    pub fn record_call(&self, ok: bool) {
        self.tool_calls.fetch_add(1, Ordering::Relaxed);
        if !ok {
            self.tool_errors.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "rpc_requests": self.rpc_requests.load(Ordering::Relaxed),
            "tool_calls": self.tool_calls.load(Ordering::Relaxed),
            "tool_errors": self.tool_errors.load(Ordering::Relaxed),
            "code_mode_runs": self.code_mode_runs.load(Ordering::Relaxed),
            "read_cache_hits": self.read_cache_hits.load(Ordering::Relaxed),
            "search_queries": self.search_queries.load(Ordering::Relaxed),
        })
    }
}

pub type SharedApprovalBroker = Arc<ApprovalBroker>;
