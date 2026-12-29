//! Central transfer manager (Phase 2).
//!
//! Tracks active + recently finished upload/download/copy transfers,
//! enforces `max_concurrent_transfers` with a semaphore (excess requests
//! fail fast with 503 `transfer_limit` instead of queueing), and carries
//! a per-transfer cancel flag that upload loops and the download stream
//! wrapper poll. History is bounded to the last [`MAX_HISTORY`] transfers.
//!
//! Uploads are NOT resumable: a cancelled/timed-out upload deletes its
//! partial file and must be restarted from byte 0.

use rand::RngCore;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_HISTORY: usize = 64;

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub struct Transfer {
    pub id: String,
    pub kind: String, // upload | download | copy
    pub name: String,
    pub bytes_done: AtomicU64,
    pub total_bytes: AtomicU64, // 0 = unknown
    status: Mutex<String>,      // active | completed | cancelled | failed
    pub started_unix: i64,
    cancel: AtomicBool,
}

impl Transfer {
    pub fn add_bytes(&self, n: u64) {
        self.bytes_done.fetch_add(n, Ordering::Relaxed);
    }
    pub fn set_total(&self, n: u64) {
        self.total_bytes.store(n, Ordering::Relaxed);
    }
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn status(&self) -> String {
        self.status.lock().map(|s| s.clone()).unwrap_or_else(|_| "active".into())
    }
    pub fn is_active(&self) -> bool {
        self.status() == "active"
    }
    /// Move to a terminal status. First terminal status wins, so a cancel
    /// racing completion reports whichever actually happened first.
    pub fn finish(&self, status: &str) {
        if let Ok(mut s) = self.status.lock() {
            if *s == "active" {
                *s = status.to_string();
            }
        }
    }
    pub fn snapshot(&self) -> TransferInfo {
        TransferInfo {
            id: self.id.clone(),
            kind: self.kind.clone(),
            name: self.name.clone(),
            bytes_done: self.bytes_done.load(Ordering::Relaxed),
            total_bytes: self.total_bytes.load(Ordering::Relaxed),
            status: self.status(),
            started_unix: self.started_unix,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct TransferInfo {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub status: String,
    pub started_unix: i64,
}

pub struct TransferManager {
    /// Effective limit; mutable at runtime (Lite/thermal policy).
    /// Lowering it never kills in-flight transfers, it only gates
    /// new acquires until active slots drain below the new limit.
    limit: AtomicUsize,
    active_slots: AtomicUsize,
    transfers: Mutex<VecDeque<Arc<Transfer>>>,
    counter: AtomicU64,
}

/// RAII concurrency slot. Drop releases the slot (cancel/disconnect/
/// completion all release through the same path).
pub struct TransferPermit {
    manager: Weak<TransferManager>,
}

impl Drop for TransferPermit {
    fn drop(&mut self) {
        if let Some(mgr) = self.manager.upgrade() {
            mgr.active_slots.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl TransferManager {
    pub fn new(max_concurrent: usize) -> Arc<Self> {
        Arc::new(Self {
            limit: AtomicUsize::new(max_concurrent.max(1)),
            active_slots: AtomicUsize::new(0),
            transfers: Mutex::new(VecDeque::with_capacity(MAX_HISTORY)),
            counter: AtomicU64::new(0),
        })
    }

    pub fn set_limit(&self, limit: usize) {
        self.limit.store(limit.max(1), Ordering::Relaxed);
    }

    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Relaxed)
    }

    pub fn active_slots(&self) -> usize {
        self.active_slots.load(Ordering::Relaxed)
    }

    /// Register a transfer and take a concurrency slot. The returned
    /// permit must be held for the whole transfer (for downloads it lives
    /// inside the response stream wrapper) and dropped when done.
    /// `Err(())` = limit reached, caller answers 503 `transfer_limit`.
    pub fn try_begin(
        self: &Arc<Self>,
        kind: &str,
        name: &str,
        total_bytes: u64,
    ) -> Result<(Arc<Transfer>, TransferPermit), ()> {
        // CAS acquire against the *current* effective limit.
        loop {
            let active = self.active_slots.load(Ordering::Relaxed);
            if active >= self.limit() {
                return Err(());
            }
            if self
                .active_slots
                .compare_exchange_weak(active, active + 1, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                break;
            }
        }
        let permit = TransferPermit { manager: Arc::downgrade(self) };
        let n = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let mut rnd = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut rnd);
        let transfer = Arc::new(Transfer {
            id: format!("tr-{n}-{:02x}{:02x}{:02x}{:02x}", rnd[0], rnd[1], rnd[2], rnd[3]),
            kind: kind.to_string(),
            name: name.to_string(),
            bytes_done: AtomicU64::new(0),
            total_bytes: AtomicU64::new(total_bytes),
            status: Mutex::new("active".to_string()),
            started_unix: now_unix(),
            cancel: AtomicBool::new(false),
        });
        if let Ok(mut list) = self.transfers.lock() {
            list.push_back(transfer.clone());
            prune(&mut list);
        }
        Ok((transfer, permit))
    }

    /// Flag a transfer for cancellation. Returns its snapshot when found
    /// (already-finished transfers are returned unchanged: cancel is
    /// idempotent), `None` when the id is unknown.
    pub fn cancel(&self, id: &str) -> Option<TransferInfo> {
        let list = self.transfers.lock().ok()?;
        let t = list.iter().find(|t| t.id == id)?;
        if t.is_active() {
            t.request_cancel();
        }
        Some(t.snapshot())
    }

    pub fn list(&self) -> Vec<TransferInfo> {
        match self.transfers.lock() {
            // Newest first: what a UI wants at the top.
            Ok(list) => list.iter().rev().map(|t| t.snapshot()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn active_count(&self) -> usize {
        match self.transfers.lock() {
            Ok(list) => list.iter().filter(|t| t.is_active()).count(),
            Err(_) => 0,
        }
    }
}

/// Keep at most MAX_HISTORY entries, dropping oldest finished first.
/// Active transfers are never pruned (their count is semaphore-bounded).
fn prune(list: &mut VecDeque<Arc<Transfer>>) {
    while list.len() > MAX_HISTORY {
        match list.iter().position(|t| !t.is_active()) {
            Some(idx) => {
                list.remove(idx);
            }
            None => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_is_enforced_and_released() {
        let mgr = TransferManager::new(2);
        let (t1, p1) = mgr.try_begin("upload", "a.bin", 10).unwrap();
        let (_t2, _p2) = mgr.try_begin("download", "b.bin", 10).unwrap();
        assert!(mgr.try_begin("upload", "c.bin", 10).is_err(), "third exceeds limit 2");
        t1.finish("completed");
        drop(p1);
        assert!(mgr.try_begin("upload", "c.bin", 10).is_ok(), "slot freed after finish");
    }

    #[test]
    fn cancel_flags_only_target() {
        let mgr = TransferManager::new(4);
        let (t1, _p1) = mgr.try_begin("upload", "a.bin", 0).unwrap();
        let (t2, _p2) = mgr.try_begin("upload", "b.bin", 0).unwrap();
        let info = mgr.cancel(&t1.id).unwrap();
        assert_eq!(info.id, t1.id);
        assert!(t1.is_cancelled());
        assert!(!t2.is_cancelled());
        assert!(mgr.cancel("tr-999-nope").is_none(), "unknown id");
        // Idempotent on finished transfers.
        t2.finish("completed");
        let info2 = mgr.cancel(&t2.id).unwrap();
        assert_eq!(info2.status, "completed");
        assert!(!t2.is_cancelled());
    }

    #[test]
    fn history_is_bounded_and_newest_first() {
        let mgr = TransferManager::new(4);
        for i in 0..(MAX_HISTORY + 10) {
            let (t, p) = mgr.try_begin("download", &format!("f{i}"), 1).unwrap();
            t.add_bytes(1);
            t.finish("completed");
            drop(p);
        }
        let list = mgr.list();
        assert_eq!(list.len(), MAX_HISTORY);
        assert_eq!(list[0].name, format!("f{}", MAX_HISTORY + 9));
        assert_eq!(list[0].bytes_done, 1);
        assert_eq!(mgr.active_count(), 0);
    }

    #[test]
    fn dynamic_limit_gates_new_acquires_only() {
        // Thermal/Lite lowering: in-flight keep slots, new acquires
        // wait (503) until active drains below the new limit.
        let mgr = TransferManager::new(4);
        let (_t1, p1) = mgr.try_begin("download", "a", 1).unwrap();
        let (_t2, p2) = mgr.try_begin("download", "b", 1).unwrap();
        mgr.set_limit(1);
        assert!(mgr.try_begin("download", "c", 1).is_err(), "2 active >= limit 1");
        drop(p1);
        assert!(mgr.try_begin("download", "c", 1).is_err(), "1 active >= limit 1");
        drop(p2);
        let (_t3, _p3) = mgr.try_begin("download", "c", 1).unwrap();
        mgr.set_limit(4);
        assert_eq!(mgr.limit(), 4);
        assert_eq!(mgr.active_slots(), 1);
    }

    #[test]
    fn first_terminal_status_wins() {
        let mgr = TransferManager::new(1);
        let (t, _p) = mgr.try_begin("upload", "x", 0).unwrap();
        t.finish("cancelled");
        t.finish("completed");
        assert_eq!(t.status(), "cancelled");
    }
}
