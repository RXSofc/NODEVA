//! Bounded in-memory service event log (start/stop/error transitions).
//! Mirrors the main structured log bound; never contains secrets.

use serde::Serialize;
use std::collections::VecDeque;
use std::sync::Mutex;

pub const MAX_EVENTS: usize = 512;

#[derive(Debug, Clone, Serialize)]
pub struct ServiceEvent {
    pub ts_unix: i64,
    pub service_id: String,
    pub event: String, // starting | running | stopping | stopped | disabled | error
    pub message: String,
}

#[derive(Default)]
pub struct ServiceEvents {
    inner: Mutex<VecDeque<ServiceEvent>>,
}

impl ServiceEvents {
    pub fn record(&self, service_id: &str, event: &str, message: impl Into<String>) {
        let entry = ServiceEvent {
            ts_unix: crate::transfers::now_unix(),
            service_id: service_id.to_string(),
            event: event.to_string(),
            message: message.into(),
        };
        if let Ok(mut q) = self.inner.lock() {
            if q.len() >= MAX_EVENTS {
                q.pop_front();
            }
            q.push_back(entry);
        }
    }

    /// Most recent events for one service, newest first, capped.
    pub fn recent_for(&self, service_id: &str, limit: usize) -> Vec<ServiceEvent> {
        match self.inner.lock() {
            Ok(q) => q
                .iter()
                .rev()
                .filter(|e| e.service_id == service_id)
                .take(limit)
                .cloned()
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_bounded_and_filtered() {
        let events = ServiceEvents::default();
        for i in 0..(MAX_EVENTS + 10) {
            events.record(if i % 2 == 0 { "media" } else { "api" }, "running", format!("e{i}"));
        }
        let media = events.recent_for("media", 5);
        assert_eq!(media.len(), 5);
        assert!(media.iter().all(|e| e.service_id == "media"));
        assert_eq!(events.recent_for("nope", 5).len(), 0);
    }
}
