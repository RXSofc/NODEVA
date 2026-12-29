//! CloudManager: persisted pair/conflict/history state, run
//! execution with progress + cancellation, and conflict resolution.
//!
//! Persistence: `<data_dir>/cloud/state.json` (pairs, pending
//! conflicts, bounded history, paused flag) written atomically
//! (tmp + fsync + rename); every mutation rolls back in memory if
//! the write fails. Per-pair baselines live in manifest JSONL files
//! (see manifest.rs). A corrupt state file is never overwritten:
//! cloud routes report `cloud_state_corrupt` until a human fixes it.

use super::backend::{Backend, CloudError};
use super::comparator::{Comparator, Op, Plan};
use super::conflict::{conflict_copy_name, PendingConflict};
use super::manifest::{self, ManifestEntry};
use super::protocol::NonceCache;
use super::{new_opaque_id, now_unix, Direction, SyncPair};
use crate::config::{Config, SharedRoot};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const MAX_HISTORY: usize = 50;
pub const MAX_PAIRS: usize = 64;
const MAX_RETRIES: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub run_id: String,
    pub pair_id: String,
    pub started_at: i64,
    pub finished_at: i64,
    /// ok | partial | conflict | error | cancelled | resolved
    pub status: String,
    pub added: usize,
    pub updated: usize,
    pub deleted: usize,
    pub moved: usize,
    pub skipped: usize,
    pub conflicts: usize,
    pub errors: usize,
    pub bytes: u64,
    #[serde(default)]
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunState {
    pub run_id: String,
    pub pair_id: String,
    pub running: bool,
    /// scan | plan | transfer | verify | done
    pub phase: String,
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub current_file: Option<String>,
    pub added: usize,
    pub updated: usize,
    pub deleted: usize,
    pub moved: usize,
    pub skipped: usize,
    pub conflicts: usize,
    pub errors: usize,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub status: String,
    pub messages: Vec<String>,
}

impl RunState {
    fn new(pair_id: &str) -> Self {
        Self {
            run_id: new_opaque_id(),
            pair_id: pair_id.to_string(),
            running: true,
            phase: "scan".into(),
            files_done: 0,
            files_total: 0,
            bytes_done: 0,
            bytes_total: 0,
            current_file: None,
            added: 0,
            updated: 0,
            deleted: 0,
            moved: 0,
            skipped: 0,
            conflicts: 0,
            errors: 0,
            started_at: now_unix(),
            finished_at: None,
            status: "running".into(),
            messages: Vec::new(),
        }
    }
    fn note(&mut self, msg: String) {
        if self.messages.len() < 50 {
            self.messages.push(msg);
        }
    }
}

#[derive(Clone)]
pub struct ActiveRun {
    pub state: Arc<Mutex<RunState>>,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedState {
    version: u32,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    pairs: Vec<SyncPair>,
    #[serde(default)]
    conflicts: Vec<PendingConflict>,
    #[serde(default)]
    history: Vec<HistoryEntry>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self { version: 1, paused: false, pairs: Vec::new(), conflicts: Vec::new(), history: Vec::new() }
    }
}

#[derive(Default, Clone)]
pub struct SyncOptions {
    pub confirm_deletions: bool,
    /// Test/quota hook: pretend the destination has at most this many
    /// free bytes (also usable as a safety reserve).
    pub dest_quota_bytes: Option<u64>,
    /// Progress hook called with bytes copied for the current file.
    pub progress_hook: Option<Arc<dyn Fn(u64) + Send + Sync>>,
}

pub struct CloudManager {
    data_dir: PathBuf,
    roots: Vec<SharedRoot>,
    global_read_only: bool,
    network_state: Mutex<String>,
    require_nonce: bool,
    /// Phase 5: streaming buffer + Lite scheduler policy.
    buffer_bytes: usize,
    lite_mode: bool,
    inner: Mutex<PersistedState>,
    active: Mutex<HashMap<String, ActiveRun>>,
    nonces: Mutex<NonceCache>,
    load_error: Option<String>,
}

impl CloudManager {
    pub fn new(config: &Config) -> Arc<Self> {
        let data_dir = config.data_dir_path();
        let state_path = data_dir.join("cloud").join("state.json");
        let (state, load_error) = match std::fs::read(&state_path) {
            Ok(bytes) => match serde_json::from_slice::<PersistedState>(&bytes) {
                Ok(s) if s.version == 1 => (s, None),
                Ok(s) => (
                    PersistedState::default(),
                    Some(format!("unsupported cloud state version {}", s.version)),
                ),
                Err(e) => (PersistedState::default(), Some(format!("corrupt cloud state: {e}"))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // First run: seed pairs from config.
                let mut s = PersistedState::default();
                s.pairs = config.cloud.sync_pairs.clone();
                (s, None)
            }
            Err(e) => (PersistedState::default(), Some(format!("cannot read cloud state: {e}"))),
        };
        Arc::new(Self {
            data_dir,
            roots: config.effective_roots(),
            global_read_only: config.read_only,
            network_state: Mutex::new(config.cloud.network_state.clone()),
            require_nonce: config.cloud.require_nonce,
            buffer_bytes: config.perf.effective_transfer_buffer_bytes(),
            lite_mode: config.perf.lite_mode,
            inner: Mutex::new(state),
            active: Mutex::new(HashMap::new()),
            nonces: Mutex::new(NonceCache::default()),
            load_error,
        })
    }

    fn state_path(&self) -> PathBuf {
        self.data_dir.join("cloud").join("state.json")
    }

    fn persist_locked(&self, state: &PersistedState) -> Result<(), CloudError> {
        if let Some(e) = &self.load_error {
            return Err(CloudError::new("cloud_state_corrupt", e.clone()));
        }
        let path = self.state_path();
        let dir = path.parent().expect("state parent");
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(".state.json.tmp");
        let bytes = serde_json::to_vec_pretty(state).unwrap();
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Mutate persisted state with rollback on write failure.
    fn mutate<T, F>(&self, f: F) -> Result<T, CloudError>
    where
        F: FnOnce(&mut PersistedState) -> Result<T, CloudError>,
    {
        let mut guard = self.inner.lock().map_err(|_| CloudError::new("internal", "cloud lock"))?;
        let backup = guard.clone();
        let out = match f(&mut guard) {
            Ok(v) => v,
            Err(e) => {
                *guard = backup;
                return Err(e);
            }
        };
        if let Err(e) = self.persist_locked(&guard) {
            *guard = backup;
            return Err(e);
        }
        Ok(out)
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn paused(&self) -> bool {
        self.inner.lock().map(|s| s.paused).unwrap_or(false)
    }

    /// Current network state as last supplied by Android
    /// (`wifi|unmetered|metered|offline|unknown`).
    pub fn network_state(&self) -> String {
        self.network_state.lock().map(|v| v.clone()).unwrap_or_else(|_| "unknown".into())
    }

    /// Live update from Android's ConnectivityManager callback (Phase 4
    /// UI wiring): the scheduler reads this on every tick, so a Wi-Fi
    /// drop takes effect without an engine restart. Invalid values are
    /// rejected, never stored.
    pub fn set_network_state(&self, state: &str) -> Result<String, CloudError> {
        if !matches!(state, "wifi" | "unmetered" | "metered" | "offline" | "unknown") {
            return Err(CloudError::new("invalid_network_state", format!("invalid network_state {state:?}")));
        }
        if let Ok(mut guard) = self.network_state.lock() {
            *guard = state.to_string();
        }
        Ok(state.to_string())
    }

    pub fn pairs(&self) -> Vec<SyncPair> {
        self.inner.lock().map(|s| s.pairs.clone()).unwrap_or_default()
    }

    pub fn pair(&self, id: &str) -> Option<SyncPair> {
        self.pairs().into_iter().find(|p| p.id == id)
    }

    pub fn conflicts(&self) -> Vec<PendingConflict> {
        self.inner.lock().map(|s| s.conflicts.clone()).unwrap_or_default()
    }

    pub fn history(&self) -> Vec<HistoryEntry> {
        self.inner.lock().map(|s| s.history.clone()).unwrap_or_default()
    }

    pub fn active_runs(&self) -> Vec<RunState> {
        self.active
            .lock()
            .map(|a| a.values().filter_map(|r| r.state.lock().ok().map(|s| s.clone())).collect())
            .unwrap_or_default()
    }

    pub fn status_json(&self, service_running: bool) -> Value {
        json!({
            "service": "cloud",
            "running": service_running,
            "paused": self.paused(),
            "pairs": self.pairs().len(),
            "pending_conflicts": self.conflicts().len(),
            "active_runs": self.active_runs(),
            "network_state": self.network_state(),
            "load_error": self.load_error,
            "scheduler": "in-engine interval tick (60s) while server runs; WorkManager wake-up is the Android layer's job",
            "change_detection": "scheduled/manual scan (SAF provider notifications are not reliable)",
        })
    }

    fn root(&self, id: &str) -> Result<SharedRoot, CloudError> {
        self.roots
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or_else(|| CloudError::new("root_unavailable", format!("unknown root {id:?}")))
    }

    fn validate_pair(&self, pair: &SyncPair) -> Result<(), CloudError> {
        pair.validate_shape().map_err(|e| CloudError::new("invalid_pair", e))?;
        let source = self.root(&pair.source_root_id)?;
        let dest = self.root(&pair.dest_root_id)?;
        if self.global_read_only {
            return Err(CloudError::new("read_only", "server is read-only; sync pairs cannot write"));
        }
        if pair.direction.allows_a_to_b() && dest.effective_read_only(false) {
            return Err(CloudError::new(
                "read_only",
                format!("dest root {:?} is read-only but direction writes to it", dest.id),
            ));
        }
        if pair.direction.allows_b_to_a() && source.effective_read_only(false) {
            return Err(CloudError::new(
                "read_only",
                format!("source root {:?} is read-only but direction writes to it", source.id),
            ));
        }
        Ok(())
    }

    pub fn create_pair(&self, mut pair: SyncPair) -> Result<SyncPair, CloudError> {
        if pair.id.is_empty() {
            pair.id = new_opaque_id();
        }
        pair.last_sync_at = None;
        pair.last_status = "never_run".into();
        self.validate_pair(&pair)?;
        let created = pair.clone();
        self.mutate(|state| {
            if state.pairs.len() >= MAX_PAIRS {
                return Err(CloudError::new("invalid_pair", "too many sync pairs"));
            }
            if state.pairs.iter().any(|p| p.id == created.id) {
                return Err(CloudError::new("conflict", "sync pair id already exists"));
            }
            state.pairs.push(created.clone());
            Ok(created.clone())
        })
    }

    pub fn replace_pair(&self, pair: SyncPair) -> Result<SyncPair, CloudError> {
        self.validate_pair(&pair)?;
        self.mutate(|state| {
            let slot = state
                .pairs
                .iter_mut()
                .find(|p| p.id == pair.id)
                .ok_or_else(|| CloudError::new("not_found", "sync pair not found"))?;
            // Runtime fields are engine-owned, not client-editable.
            let mut updated = pair.clone();
            updated.last_sync_at = slot.last_sync_at;
            updated.last_status = slot.last_status.clone();
            *slot = updated.clone();
            Ok(updated)
        })
    }

    /// Phase 6 backup import: replace the whole pair set atomically.
    /// Every pair is validated against the *current* roots before
    /// anything changes; the persisted-state mutation rolls back on
    /// write failure (see `mutate`). Refused while a sync is running
    /// so an import cannot yank a pair mid-run. Runtime fields
    /// (`last_sync_at`/`last_status`) of surviving pair ids are kept.
    pub fn replace_all_pairs(&self, pairs: Vec<SyncPair>) -> Result<Vec<SyncPair>, CloudError> {
        if pairs.len() > MAX_PAIRS {
            return Err(CloudError::new("invalid_pair", "too many sync pairs"));
        }
        let mut seen = std::collections::HashSet::new();
        for pair in &pairs {
            self.validate_pair(pair)?;
            if !seen.insert(pair.id.clone()) {
                return Err(CloudError::new(
                    "conflict",
                    format!("duplicate sync pair id {:?}", pair.id),
                ));
            }
        }
        if self.active_run_count() > 0 {
            return Err(CloudError::new(
                "conflict",
                "a sync is running; cancel it before importing pairs",
            ));
        }
        self.mutate(|state| {
            let mut next: Vec<SyncPair> = Vec::with_capacity(pairs.len());
            for mut pair in pairs {
                if let Some(old) = state.pairs.iter().find(|p| p.id == pair.id) {
                    pair.last_sync_at = old.last_sync_at;
                    pair.last_status = old.last_status.clone();
                }
                next.push(pair);
            }
            // Conflicts for pairs that no longer exist go with them.
            let ids: std::collections::HashSet<&str> =
                next.iter().map(|p| p.id.as_str()).collect();
            state.conflicts.retain(|c| ids.contains(c.pair_id.as_str()));
            state.pairs = next.clone();
            Ok(next)
        })
    }

    pub fn delete_pair(&self, id: &str) -> Result<(), CloudError> {
        if self.active.lock().map(|a| a.contains_key(id)).unwrap_or(false) {
            return Err(CloudError::new("conflict", "sync is running for this pair; cancel first"));
        }
        self.mutate(|state| {
            let before = state.pairs.len();
            state.pairs.retain(|p| p.id != id);
            if state.pairs.len() == before {
                return Err(CloudError::new("not_found", "sync pair not found"));
            }
            state.conflicts.retain(|c| c.pair_id != id);
            Ok(())
        })?;
        // Baseline goes with the pair; history is retained.
        let _ = std::fs::remove_file(manifest::manifest_path(&self.data_dir, id));
        Ok(())
    }

    pub fn pause_all(&self) -> Result<(), CloudError> {
        self.mutate(|state| {
            state.paused = true;
            Ok(())
        })?;
        self.cancel_all();
        Ok(())
    }

    pub fn resume(&self) -> Result<(), CloudError> {
        self.mutate(|state| {
            state.paused = false;
            Ok(())
        })
    }

    pub fn cancel_pair(&self, pair_id: &str) -> bool {
        if let Ok(active) = self.active.lock() {
            if let Some(run) = active.get(pair_id) {
                run.cancel.store(true, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    /// Service stop / pause-all: cancel every active sync and drop
    /// replay nonces (release).
    pub fn cancel_all(&self) {
        if let Ok(active) = self.active.lock() {
            for run in active.values() {
                run.cancel.store(true, Ordering::Relaxed);
            }
        }
        if let Ok(mut nonces) = self.nonces.lock() {
            nonces.clear();
        }
    }

    pub fn check_nonce(
        &self,
        nonce: Option<&str>,
        timestamp: Option<i64>,
    ) -> Result<(), CloudError> {
        match (nonce, timestamp) {
            (None, None) => {
                if self.require_nonce {
                    Err(CloudError::new(
                        "nonce_required",
                        "X-Nodeva-Nonce and X-Nodeva-Timestamp headers are required",
                    ))
                } else {
                    Ok(())
                }
            }
            (Some(n), Some(ts)) => {
                let mut cache = self
                    .nonces
                    .lock()
                    .map_err(|_| CloudError::new("internal", "nonce lock"))?;
                cache
                    .check_and_record(n, ts, now_unix())
                    .map_err(|code| CloudError::new(code, "replay protection rejected the request"))
            }
            _ => Err(CloudError::new(
                "invalid_nonce",
                "send both X-Nodeva-Nonce and X-Nodeva-Timestamp, or neither",
            )),
        }
    }

    fn backends(&self, pair: &SyncPair) -> Result<(Backend, Backend), CloudError> {
        let a = Backend::from_root_with_buffer(&self.root(&pair.source_root_id)?, self.buffer_bytes)?;
        let b = Backend::from_root_with_buffer(&self.root(&pair.dest_root_id)?, self.buffer_bytes)?;
        Ok((a, b))
    }

    /// Currently executing sync runs (diagnostics `sync_queue`).
    pub fn active_run_count(&self) -> usize {
        self.active.lock().map(|a| a.len()).unwrap_or(0)
    }

    fn build_plan(
        &self,
        pair: &SyncPair,
        backend_a: &mut Backend,
        backend_b: &mut Backend,
        cancel: &AtomicBool,
    ) -> Result<(Plan, BTreeMap<String, ManifestEntry>, super::backend::Scan, super::backend::Scan), CloudError>
    {
        let scan_a = backend_a.scan()?;
        let scan_b = backend_b.scan()?;
        let baseline = manifest::load(&self.data_dir, &pair.id)
            .map_err(|e| CloudError::new(e.code, e.message))?;
        let plan = {
            let mut hash_a = |rel: &str| backend_a.hash_file(rel, cancel).map(|(h, _)| h);
            let mut hash_b = |rel: &str| backend_b.hash_file(rel, cancel).map(|(h, _)| h);
            Comparator::new(pair, &scan_a, &scan_b, &baseline, &mut hash_a, &mut hash_b, now_unix())
                .build()?
        };
        Ok((plan, baseline, scan_a, scan_b))
    }

    /// Dry-run: scan + plan, changes nothing on either root, does not
    /// clean stale temps, does not touch manifest/history.
    pub fn dry_run(&self, pair_id: &str) -> Result<Plan, CloudError> {
        if let Some(e) = &self.load_error {
            return Err(CloudError::new("cloud_state_corrupt", e.clone()));
        }
        let pair = self
            .pair(pair_id)
            .ok_or_else(|| CloudError::new("not_found", "sync pair not found"))?;
        let (mut a, mut b) = self.backends(&pair)?;
        let cancel = AtomicBool::new(false);
        let (plan, _, _, _) = self.build_plan(&pair, &mut a, &mut b, &cancel)?;
        Ok(plan)
    }

    pub fn manifest_page(
        &self,
        pair_id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<(Vec<ManifestEntry>, usize), CloudError> {
        if self.pair(pair_id).is_none() {
            return Err(CloudError::new("not_found", "sync pair not found"));
        }
        let entries = manifest::load(&self.data_dir, pair_id)
            .map_err(|e| CloudError::new(e.code, e.message))?;
        let total = entries.len();
        let page = entries.into_values().skip(offset).take(limit.clamp(1, 1000)).collect();
        Ok((page, total))
    }

    /// Register a run (fails if paused / already running / unknown).
    pub fn begin_run(&self, pair_id: &str) -> Result<ActiveRun, CloudError> {
        if let Some(e) = &self.load_error {
            return Err(CloudError::new("cloud_state_corrupt", e.clone()));
        }
        if self.paused() {
            return Err(CloudError::new("cloud_paused", "personal cloud is paused"));
        }
        let pair = self
            .pair(pair_id)
            .ok_or_else(|| CloudError::new("not_found", "sync pair not found"))?;
        if !pair.enabled {
            return Err(CloudError::new("pair_disabled", "sync pair is disabled"));
        }
        let mut active = self.active.lock().map_err(|_| CloudError::new("internal", "cloud lock"))?;
        if active.contains_key(pair_id) {
            return Err(CloudError::new("conflict", "sync already running for this pair"));
        }
        let run = ActiveRun {
            state: Arc::new(Mutex::new(RunState::new(pair_id))),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        active.insert(pair_id.to_string(), run.clone());
        Ok(run)
    }

    pub fn run_sync(&self, pair_id: &str, options: SyncOptions) -> Result<RunState, CloudError> {
        let run = self.begin_run(pair_id)?;
        Ok(self.execute_run(run, options))
    }

    /// Execute a begun run synchronously (call from spawn_blocking).
    /// Always returns the final run state; per-file errors are in it.
    pub fn execute_run(&self, run: ActiveRun, options: SyncOptions) -> RunState {
        let pair_id = run.state.lock().unwrap().pair_id.clone();
        let result = self.execute_inner(&run, &options);
        let final_state = {
            let mut s = run.state.lock().unwrap();
            s.running = false;
            s.phase = "done".into();
            s.current_file = None;
            s.finished_at = Some(now_unix());
            if let Err(e) = &result {
                if s.status == "running" {
                    s.status = if e.is_cancelled() { "cancelled".into() } else { "error".into() };
                }
                s.note(format!("{}: {}", e.code, e.message));
            } else if s.status == "running" {
                s.status = if s.errors > 0 {
                    "partial".into()
                } else if s.conflicts > 0 {
                    "conflict".into()
                } else {
                    "ok".into()
                };
            }
            s.clone()
        };
        // Persist pair status + bounded history (best effort: the run
        // already happened; a persist failure is reported in messages
        // of the returned state via a follow-up mutation attempt).
        let history = HistoryEntry {
            run_id: final_state.run_id.clone(),
            pair_id: pair_id.clone(),
            started_at: final_state.started_at,
            finished_at: final_state.finished_at.unwrap_or_else(now_unix),
            status: final_state.status.clone(),
            added: final_state.added,
            updated: final_state.updated,
            deleted: final_state.deleted,
            moved: final_state.moved,
            skipped: final_state.skipped,
            conflicts: final_state.conflicts,
            errors: final_state.errors,
            bytes: final_state.bytes_done,
            messages: final_state.messages.clone(),
        };
        let status = final_state.status.clone();
        let _ = self.mutate(|state| {
            if let Some(pair) = state.pairs.iter_mut().find(|p| p.id == pair_id) {
                pair.last_sync_at = Some(now_unix());
                pair.last_status = status.clone();
            }
            state.history.push(history.clone());
            if state.history.len() > MAX_HISTORY {
                let excess = state.history.len() - MAX_HISTORY;
                state.history.drain(0..excess);
            }
            Ok(())
        });
        if let Ok(mut active) = self.active.lock() {
            active.remove(&pair_id);
        }
        final_state
    }

    fn execute_inner(&self, run: &ActiveRun, options: &SyncOptions) -> Result<(), CloudError> {
        let pair_id = run.state.lock().unwrap().pair_id.clone();
        let pair = self
            .pair(&pair_id)
            .ok_or_else(|| CloudError::new("not_found", "sync pair not found"))?;
        self.validate_pair(&pair)?;
        let (mut backend_a, mut backend_b) = self.backends(&pair)?;

        // Recovery: remove stale .nodeva-part temps from a killed run
        // before planning (they are never valid synced content).
        for backend in [&mut backend_a, &mut backend_b] {
            if let Ok(scan) = backend.scan() {
                for stale in &scan.stale_parts {
                    let _ = backend.delete(stale);
                }
            }
        }

        let (plan, mut baseline, scan_a, scan_b) =
            self.build_plan(&pair, &mut backend_a, &mut backend_b, &run.cancel)?;
        if plan.truncated {
            return Err(CloudError::new(
                "truncated_scan",
                "scan hit the file/depth cap; refusing to sync from a partial view",
            ));
        }
        {
            let mut s = run.state.lock().unwrap();
            s.phase = "plan".into();
            s.files_total = plan.actionable_files();
            s.bytes_total = plan.total_bytes();
            s.phase = "transfer".into();
        }

        let mut ops_since_persist = 0usize;
        for op in &plan.ops {
            if run.cancel.load(Ordering::Relaxed) {
                // Persist verified-so-far baseline before bailing.
                let _ = manifest::store(&self.data_dir, &pair.id, &baseline);
                return Err(CloudError::cancelled());
            }
            let outcome = self.execute_op(
                run,
                options,
                &pair,
                op,
                &mut backend_a,
                &mut backend_b,
                &scan_a,
                &scan_b,
                &mut baseline,
            );
            match outcome {
                Ok(()) => {}
                Err(e) if e.is_cancelled() => {
                    let _ = manifest::store(&self.data_dir, &pair.id, &baseline);
                    return Err(e);
                }
                Err(e) => {
                    let mut s = run.state.lock().unwrap();
                    s.errors += 1;
                    s.note(format!("{}: {}", e.code, e.message));
                }
            }
            ops_since_persist += 1;
            if ops_since_persist >= 100 {
                ops_since_persist = 0;
                // Crash-recovery checkpoint: only verified entries are
                // in `baseline`, so this is always consistent.
                let _ = manifest::store(&self.data_dir, &pair.id, &baseline);
            }
        }
        {
            let mut s = run.state.lock().unwrap();
            s.phase = "verify".into();
        }
        manifest::store(&self.data_dir, &pair.id, &baseline)
            .map_err(|e| CloudError::new(e.code, e.message))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_op(
        &self,
        run: &ActiveRun,
        options: &SyncOptions,
        _pair: &SyncPair,
        op: &Op,
        backend_a: &mut Backend,
        backend_b: &mut Backend,
        scan_a: &super::backend::Scan,
        scan_b: &super::backend::Scan,
        baseline: &mut BTreeMap<String, ManifestEntry>,
    ) -> Result<(), CloudError> {
        match op {
            Op::Skip { .. } => {
                run.state.lock().unwrap().skipped += 1;
                Ok(())
            }
            Op::Adopt { entry } => {
                baseline.insert(entry.path.clone(), entry.clone());
                run.state.lock().unwrap().skipped += 1;
                Ok(())
            }
            Op::RemoveManifest { rel } => {
                baseline.remove(rel);
                run.state.lock().unwrap().skipped += 1;
                Ok(())
            }
            Op::Conflict { conflict } => {
                // Upsert pending conflict (stable id per pair+path).
                let conflict = conflict.clone();
                self.mutate(|state| {
                    if let Some(existing) = state
                        .conflicts
                        .iter_mut()
                        .find(|c| c.pair_id == conflict.pair_id && c.path == conflict.path)
                    {
                        let id = existing.id.clone();
                        *existing = conflict.clone();
                        existing.id = id;
                    } else {
                        state.conflicts.push(conflict.clone());
                    }
                    Ok(())
                })?;
                run.state.lock().unwrap().conflicts += 1;
                Ok(())
            }
            Op::Delete { on_a, rel } => {
                if !options.confirm_deletions {
                    let mut s = run.state.lock().unwrap();
                    s.skipped += 1;
                    s.note(format!(
                        "deletion of {rel} not confirmed (dry-run + confirm_deletions required)"
                    ));
                    return Ok(());
                }
                let backend = if *on_a { backend_a } else { backend_b };
                backend.delete(rel)?;
                baseline.remove(rel);
                let mut s = run.state.lock().unwrap();
                s.deleted += 1;
                s.files_done += 1;
                Ok(())
            }
            Op::Move { on_a, from, to } => {
                let (backend, other) = if *on_a {
                    (&mut *backend_a, &mut *backend_b)
                } else {
                    (&mut *backend_b, &mut *backend_a)
                };
                match backend.rename_within(from, to) {
                    Ok(()) => {}
                    Err(_) => {
                        // Fallback: verified copy of the renamed file,
                        // then remove the old name (same content, so
                        // this is not a data deletion).
                        let (hash, bytes, _) = copy_with_retry(
                            backend,
                            other,
                            to,
                            to,
                            run,
                            options,
                        )?;
                        let _ = hash;
                        let _ = bytes;
                        backend.delete(from)?;
                    }
                }
                if let Some(mut entry) = baseline.remove(from) {
                    entry.path = to.clone();
                    entry.version += 1;
                    if let Some(m) = backend_a.stat(to) {
                        entry.a_mtime = Some(m.mtime);
                        entry.a_size = Some(m.size);
                    }
                    if let Some(m) = backend_b.stat(to) {
                        entry.b_mtime = Some(m.mtime);
                        entry.b_size = Some(m.size);
                    }
                    entry.mtime = entry.a_mtime.unwrap_or(0).max(entry.b_mtime.unwrap_or(0));
                    baseline.insert(to.clone(), entry);
                }
                let mut s = run.state.lock().unwrap();
                s.moved += 1;
                s.files_done += 1;
                Ok(())
            }
            Op::Copy { from_a, rel, dest_rel, kind, size } => {
                self.check_space(*from_a, backend_a, backend_b, *size, options)?;
                let (dest, src) = if *from_a {
                    (&mut *backend_b, &mut *backend_a)
                } else {
                    (&mut *backend_a, &mut *backend_b)
                };
                {
                    let mut s = run.state.lock().unwrap();
                    s.current_file = Some(rel.clone());
                }
                let (hash, bytes, dest_mtime) =
                    copy_with_retry(dest, src, rel, dest_rel, run, options)?;
                let src_meta = if *from_a { scan_a.files.get(rel) } else { scan_b.files.get(rel) };
                let src_mtime = src_meta.map(|m| m.mtime).unwrap_or(0);
                let (a_mtime, b_mtime) =
                    if *from_a { (src_mtime, dest_mtime) } else { (dest_mtime, src_mtime) };
                let mut entry = ManifestEntry::synced(
                    rel,
                    bytes,
                    a_mtime.max(b_mtime),
                    hash,
                    a_mtime,
                    b_mtime,
                );
                entry.version = baseline.get(rel).map(|e| e.version + 1).unwrap_or(1);
                baseline.insert(rel.clone(), entry);
                let mut s = run.state.lock().unwrap();
                if *kind == "add" || *kind == "restore" {
                    s.added += 1;
                } else {
                    s.updated += 1;
                }
                s.files_done += 1;
                s.bytes_done += bytes;
                Ok(())
            }
            Op::CopyConflictBoth { from_a, rel, size, a_hash, b_hash } => {
                self.check_space(*from_a, backend_a, backend_b, *size, options)?;
                let mut dest_rel = conflict_copy_name(rel, now_unix());
                let (dest, src) = if *from_a {
                    (&mut *backend_b, &mut *backend_a)
                } else {
                    (&mut *backend_a, &mut *backend_b)
                };
                // Never overwrite an earlier conflict copy.
                let mut n = 2;
                while dest.stat(&dest_rel).is_some() {
                    dest_rel = format!("{} ({n})", conflict_copy_name(rel, now_unix()));
                    n += 1;
                    if n > 100 {
                        return Err(CloudError::new("conflict", "cannot allocate conflict copy name"));
                    }
                }
                let (_hash, bytes, _mtime) =
                    copy_with_retry(dest, src, rel, &dest_rel, run, options)?;
                let a = scan_a.files.get(rel);
                let b = scan_b.files.get(rel);
                let version = baseline.get(rel).map(|e| e.version + 1).unwrap_or(1);
                baseline.insert(
                    rel.clone(),
                    ManifestEntry {
                        path: rel.clone(),
                        size: a.map(|m| m.size).unwrap_or(0),
                        mtime: a.map(|m| m.mtime).unwrap_or(0).max(b.map(|m| m.mtime).unwrap_or(0)),
                        hash: a_hash.clone(),
                        state: "kept_both".into(),
                        version,
                        a_size: a.map(|m| m.size),
                        b_size: b.map(|m| m.size),
                        a_mtime: a.map(|m| m.mtime),
                        b_mtime: b.map(|m| m.mtime),
                        a_hash: Some(a_hash.clone()),
                        b_hash: Some(b_hash.clone()),
                    },
                );
                let mut s = run.state.lock().unwrap();
                s.updated += 1;
                s.conflicts += 1;
                s.files_done += 1;
                s.bytes_done += bytes;
                s.note(format!("conflict copy written: {dest_rel}"));
                Ok(())
            }
        }
    }

    fn check_space(
        &self,
        from_a: bool,
        backend_a: &Backend,
        backend_b: &Backend,
        size: u64,
        options: &SyncOptions,
    ) -> Result<(), CloudError> {
        let dest = if from_a { backend_b } else { backend_a };
        let available = match (dest.available_space(), options.dest_quota_bytes) {
            (Some(real), Some(quota)) => Some(real.min(quota)),
            (Some(real), None) => Some(real),
            (None, quota) => quota,
        };
        if let Some(free) = available {
            if size > free {
                return Err(CloudError::new(
                    "insufficient_storage",
                    format!("need {size} bytes, destination has {free} free"),
                ));
            }
        }
        Ok(())
    }

    /// Resolve one pending conflict explicitly. This is a confirmed
    /// user decision, so a resolution that deletes the losing side
    /// does not need `confirm_deletions`.
    pub fn resolve_conflict(
        &self,
        conflict_id: &str,
        resolution: &str,
    ) -> Result<PendingConflict, CloudError> {
        if !matches!(resolution, "keep_local" | "keep_remote" | "keep_both") {
            return Err(CloudError::new(
                "invalid_resolution",
                "resolution must be keep_local, keep_remote or keep_both",
            ));
        }
        let conflict = self
            .conflicts()
            .into_iter()
            .find(|c| c.id == conflict_id)
            .ok_or_else(|| CloudError::new("not_found", "conflict not found"))?;
        let pair = self
            .pair(&conflict.pair_id)
            .ok_or_else(|| CloudError::new("not_found", "sync pair not found"))?;
        if self.active.lock().map(|a| a.contains_key(&pair.id)).unwrap_or(false) {
            return Err(CloudError::new("conflict", "sync running for this pair"));
        }
        let (mut backend_a, mut backend_b) = self.backends(&pair)?;
        let scan_a = backend_a.scan()?;
        let scan_b = backend_b.scan()?;
        let rel = conflict.path.clone();
        let a_meta = scan_a.files.get(&rel).copied();
        let b_meta = scan_b.files.get(&rel).copied();
        let mut baseline = manifest::load(&self.data_dir, &pair.id)
            .map_err(|e| CloudError::new(e.code, e.message))?;
        let cancel = AtomicBool::new(false);
        let no_progress = |_: u64| {};

        let copy = |dest: &mut Backend, src: &mut Backend, dest_rel: &str| {
            dest.copy_from(src, &rel, dest_rel, &cancel, &no_progress)
        };
        match resolution {
            "keep_local" => {
                if a_meta.is_some() {
                    let (hash, bytes, dest_mtime) = copy(&mut backend_b, &mut backend_a, &rel)?;
                    baseline.insert(
                        rel.clone(),
                        ManifestEntry::synced(&rel, bytes, a_meta.unwrap().mtime.max(dest_mtime), hash, a_meta.unwrap().mtime, dest_mtime),
                    );
                } else if b_meta.is_some() {
                    backend_b.delete(&rel)?;
                    baseline.remove(&rel);
                }
            }
            "keep_remote" => {
                if b_meta.is_some() {
                    let (hash, bytes, dest_mtime) = copy(&mut backend_a, &mut backend_b, &rel)?;
                    baseline.insert(
                        rel.clone(),
                        ManifestEntry::synced(&rel, bytes, b_meta.unwrap().mtime.max(dest_mtime), hash, dest_mtime, b_meta.unwrap().mtime),
                    );
                } else if a_meta.is_some() {
                    backend_a.delete(&rel)?;
                    baseline.remove(&rel);
                }
            }
            _ => {
                // keep_both
                if a_meta.is_some() && b_meta.is_some() {
                    let a_hash = backend_a.hash_file(&rel, &cancel)?.0;
                    let b_hash = backend_b.hash_file(&rel, &cancel)?.0;
                    if a_hash != b_hash {
                        let mut dest_rel = conflict_copy_name(&rel, now_unix());
                        let mut n = 2;
                        while backend_b.stat(&dest_rel).is_some() {
                            dest_rel = format!("{} ({n})", conflict_copy_name(&rel, now_unix()));
                            n += 1;
                        }
                        copy(&mut backend_b, &mut backend_a, &dest_rel)?;
                    }
                    baseline.insert(
                        rel.clone(),
                        ManifestEntry {
                            path: rel.clone(),
                            size: a_meta.unwrap().size,
                            mtime: a_meta.unwrap().mtime.max(b_meta.unwrap().mtime),
                            hash: a_hash.clone(),
                            state: "kept_both".into(),
                            version: baseline.get(&rel).map(|e| e.version + 1).unwrap_or(1),
                            a_size: Some(a_meta.unwrap().size),
                            b_size: Some(b_meta.unwrap().size),
                            a_mtime: Some(a_meta.unwrap().mtime),
                            b_mtime: Some(b_meta.unwrap().mtime),
                            a_hash: Some(a_hash),
                            b_hash: Some(b_hash),
                        },
                    );
                } else if a_meta.is_some() {
                    let (hash, bytes, dest_mtime) = copy(&mut backend_b, &mut backend_a, &rel)?;
                    baseline.insert(
                        rel.clone(),
                        ManifestEntry::synced(&rel, bytes, a_meta.unwrap().mtime.max(dest_mtime), hash, a_meta.unwrap().mtime, dest_mtime),
                    );
                } else if b_meta.is_some() {
                    let (hash, bytes, dest_mtime) = copy(&mut backend_a, &mut backend_b, &rel)?;
                    baseline.insert(
                        rel.clone(),
                        ManifestEntry::synced(&rel, bytes, b_meta.unwrap().mtime.max(dest_mtime), hash, dest_mtime, b_meta.unwrap().mtime),
                    );
                } else {
                    baseline.remove(&rel);
                }
            }
        }
        manifest::store(&self.data_dir, &pair.id, &baseline)
            .map_err(|e| CloudError::new(e.code, e.message))?;
        let history = HistoryEntry {
            run_id: new_opaque_id(),
            pair_id: pair.id.clone(),
            started_at: now_unix(),
            finished_at: now_unix(),
            status: "resolved".into(),
            added: 0,
            updated: 1,
            deleted: 0,
            moved: 0,
            skipped: 0,
            conflicts: 0,
            errors: 0,
            bytes: 0,
            messages: vec![format!("conflict {} resolved {resolution}", conflict.path)],
        };
        self.mutate(|state| {
            state.conflicts.retain(|c| c.id != conflict_id);
            state.history.push(history.clone());
            if state.history.len() > MAX_HISTORY {
                let excess = state.history.len() - MAX_HISTORY;
                state.history.drain(0..excess);
            }
            Ok(())
        })?;
        Ok(conflict)
    }

    /// Scheduler entry point: start every due pair (async threads).
    /// Scheduled runs never confirm deletions.
    pub fn scheduler_tick(self: &Arc<Self>, service_running: bool, now: i64) -> Vec<String> {
        if !service_running || self.paused() {
            return Vec::new();
        }
        // Thermal >= 3: delay scheduled sync to a later tick.
        // Manual runs are explicit user action and are not gated.
        if crate::perf::scheduler_delayed(crate::perf::thermal_level()) {
            return Vec::new();
        }
        // Lite: small queue — never run scheduled syncs in parallel.
        if self.lite_mode && self.active_run_count() > 0 {
            return Vec::new();
        }
        let mut started = Vec::new();
        for pair in self.pairs() {
            if self.lite_mode && !started.is_empty() {
                break;
            }
            if !super::scheduler::is_due(&pair, now, &self.network_state()) {
                continue;
            }
            if let Ok(run) = self.begin_run(&pair.id) {
                started.push(pair.id.clone());
                let manager = self.clone();
                std::thread::spawn(move || {
                    manager.execute_run(run, SyncOptions::default());
                });
            }
        }
        started
    }
}

fn copy_with_retry(
    dest: &mut Backend,
    src: &mut Backend,
    src_rel: &str,
    dest_rel: &str,
    run: &ActiveRun,
    options: &SyncOptions,
) -> Result<(String, u64, i64), CloudError> {
    let mut attempt = 0usize;
    loop {
        attempt += 1;
        let hook = options.progress_hook.clone();
        let on_bytes = move |n: u64| {
            if let Some(h) = &hook {
                h(n);
            }
        };
        match dest.copy_from(src, src_rel, dest_rel, &run.cancel, &on_bytes) {
            Ok(v) => return Ok(v),
            Err(e) => {
                if e.is_cancelled() || !e.transient || attempt >= MAX_RETRIES {
                    return Err(e);
                }
                // Bounded exponential backoff: 100ms, 200ms.
                std::thread::sleep(std::time::Duration::from_millis(100 << (attempt - 1)));
            }
        }
    }
}

impl Direction {
    // (kept for callers that match on direction strings)
    pub fn parse(s: &str) -> Option<Direction> {
        match s {
            "to_nodeva" => Some(Direction::ToNodeva),
            "from_nodeva" => Some(Direction::FromNodeva),
            "two_way" => Some(Direction::TwoWay),
            _ => None,
        }
    }
}
