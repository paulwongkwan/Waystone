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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ApprovalEvent {
    Requested(PendingApprovalRequest),
    Expired { id: String },
}

#[derive(Default)]
pub struct ApprovalBroker {
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, (PendingApprovalRequest, oneshot::Sender<ApprovalDecision>)>>,
    queue: Mutex<VecDeque<PendingApprovalRequest>>,
    session_allowed: Mutex<HashSet<String>>,
    events: Option<broadcast::Sender<ApprovalEvent>>,
}

impl ApprovalBroker {
    pub fn new() -> (Self, broadcast::Receiver<ApprovalEvent>) {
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

    pub fn subscribe(&self) -> Option<broadcast::Receiver<ApprovalEvent>> {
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
        self.request_approval_with_timeout(
            plugin_id,
            tool_name,
            args_preview,
            std::time::Duration::from_secs(120),
        )
        .await
    }

    pub async fn request_approval_with_timeout(
        &self,
        plugin_id: &str,
        tool_name: &str,
        args_preview: String,
        timeout: std::time::Duration,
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
        struct PendingApprovalGuard<'a> {
            broker: &'a ApprovalBroker,
            id: String,
            armed: bool,
        }
        impl Drop for PendingApprovalGuard<'_> {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                let removed = self
                    .broker
                    .pending
                    .lock()
                    .ok()
                    .and_then(|mut map| map.remove(&self.id))
                    .is_some();
                if let Ok(mut q) = self.broker.queue.lock() {
                    q.retain(|r| r.id != self.id);
                }
                if removed {
                    if let Some(ref events) = self.broker.events {
                        let _ = events.send(ApprovalEvent::Expired {
                            id: self.id.clone(),
                        });
                    }
                }
            }
        }
        let mut guard = PendingApprovalGuard {
            broker: self,
            id: id.clone(),
            armed: true,
        };
        if let Some(ref events) = self.events {
            let _ = events.send(ApprovalEvent::Requested(req));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(decision)) => {
                guard.armed = false;
                if decision == ApprovalDecision::AllowSession {
                    if let Ok(mut s) = self.session_allowed.lock() {
                        s.insert(qualified);
                    }
                }
                Ok(decision)
            }
            _ => {
                drop(guard);
                Err(format!(
                    "Approval request for `{qualified}` timed out or was cancelled."
                ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn allow_once_and_deny_resolve_requests() {
        let (broker, mut rx) = ApprovalBroker::new();
        let broker = Arc::new(broker);

        let b1 = Arc::clone(&broker);
        let h1 = tokio::spawn(async move {
            b1.request_approval("gmail", "reply", "{}".into()).await
        });
        let ev1 = rx.recv().await.unwrap();
        let id1 = match ev1 {
            ApprovalEvent::Requested(req) => {
                assert_eq!(req.plugin_id, "gmail");
                assert_eq!(req.tool_name, "reply");
                req.id
            }
            ApprovalEvent::Expired { .. } => panic!("expected Requested event"),
        };
        assert!(broker.resolve(&id1, ApprovalDecision::AllowOnce));
        assert_eq!(h1.await.unwrap().unwrap(), ApprovalDecision::AllowOnce);
        assert!(!broker.is_session_allowed("gmail__reply"));
        assert!(broker.next_pending().is_none());

        let b2 = Arc::clone(&broker);
        let h2 = tokio::spawn(async move {
            b2.request_approval("gmail", "reply", "{}".into()).await
        });
        let id2 = match rx.recv().await.unwrap() {
            ApprovalEvent::Requested(req) => req.id,
            ApprovalEvent::Expired { .. } => panic!("expected Requested event"),
        };
        assert!(broker.resolve(&id2, ApprovalDecision::Deny));
        assert_eq!(h2.await.unwrap().unwrap(), ApprovalDecision::Deny);
        assert!(broker.next_pending().is_none());
    }

    #[tokio::test]
    async fn allow_session_caches_qualified_tool() {
        let (broker, mut rx) = ApprovalBroker::new();
        let broker = Arc::new(broker);

        let b1 = Arc::clone(&broker);
        let h1 = tokio::spawn(async move {
            b1.request_approval("gmail", "send_message", "{}".into())
                .await
        });
        let id = match rx.recv().await.unwrap() {
            ApprovalEvent::Requested(req) => req.id,
            ApprovalEvent::Expired { .. } => panic!("expected Requested event"),
        };
        assert!(broker.resolve(&id, ApprovalDecision::AllowSession));
        assert_eq!(h1.await.unwrap().unwrap(), ApprovalDecision::AllowSession);
        assert!(broker.is_session_allowed("gmail__send_message"));

        // Subsequent request succeeds immediately without emitting another event.
        let res = broker
            .request_approval("gmail", "send_message", "{}".into())
            .await
            .unwrap();
        assert_eq!(res, ApprovalDecision::AllowSession);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn timeout_clears_pending_and_emits_expired() {
        let (broker, mut rx) = ApprovalBroker::new();

        let err = broker
            .request_approval_with_timeout(
                "gmail",
                "reply",
                "{}".into(),
                Duration::from_millis(30),
            )
            .await
            .unwrap_err();
        assert!(err.contains("timed out or was cancelled"));

        let req_id = match rx.recv().await.unwrap() {
            ApprovalEvent::Requested(req) => req.id,
            ApprovalEvent::Expired { .. } => panic!("expected Requested event first"),
        };
        match rx.recv().await.unwrap() {
            ApprovalEvent::Expired { id } => assert_eq!(id, req_id),
            ApprovalEvent::Requested(_) => panic!("expected Expired event second"),
        }
        assert!(broker.next_pending().is_none());
    }

    #[tokio::test]
    async fn dropped_approval_future_cleans_up_pending_and_emits_expired() {
        let (broker, mut rx) = ApprovalBroker::new();
        let broker = Arc::new(broker);

        let b1 = Arc::clone(&broker);
        let handle = tokio::spawn(async move {
            b1.request_approval("gmail", "delete", "{}".into()).await
        });

        let req_id = match rx.recv().await.unwrap() {
            ApprovalEvent::Requested(req) => req.id,
            ApprovalEvent::Expired { .. } => panic!("expected Requested event"),
        };
        assert!(broker.next_pending().is_some());

        handle.abort();
        let _ = handle.await;

        match rx.recv().await.unwrap() {
            ApprovalEvent::Expired { id } => assert_eq!(id, req_id),
            ApprovalEvent::Requested(_) => panic!("expected Expired event on abort"),
        }
        assert!(broker.next_pending().is_none());
        assert!(!broker.resolve(&req_id, ApprovalDecision::AllowOnce));
    }
}
