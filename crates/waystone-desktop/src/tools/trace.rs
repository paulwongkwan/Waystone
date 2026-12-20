use crate::model::ActionTraceEntry;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_TRACE_ENTRIES: usize = 200;

static ACTION_TRACE: Mutex<VecDeque<ActionTraceEntry>> = Mutex::new(VecDeque::new());

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn record_trace(
    tool: &str,
    app: &str,
    window_id: Option<i64>,
    summary: impl Into<String>,
    ok: bool,
    duration_ms: u64,
) {
    let entry = ActionTraceEntry {
        timestamp_ms: now_epoch_ms(),
        tool: tool.to_string(),
        app: app.to_string(),
        window_id,
        summary: summary.into(),
        ok,
        duration_ms,
    };
    let mut guard = ACTION_TRACE.lock().unwrap_or_else(|e| e.into_inner());
    while guard.len() >= MAX_TRACE_ENTRIES {
        guard.pop_front();
    }
    guard.push_back(entry);
}

pub fn recent_traces(limit: usize) -> Vec<ActionTraceEntry> {
    let guard = ACTION_TRACE.lock().unwrap_or_else(|e| e.into_inner());
    let take_n = limit.clamp(1, MAX_TRACE_ENTRIES);
    guard.iter().rev().take(take_n).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_trace_caps_at_200_entries() {
        for i in 0..225 {
            record_trace("click", "MockApp", Some(1), format!("step {i}"), true, 5);
        }
        let entries = recent_traces(200);
        assert_eq!(entries.len(), 200);
        assert_eq!(entries[0].summary, "step 224");
    }
}
