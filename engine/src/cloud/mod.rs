//! Phase 4 Personal Cloud: optional sync service (`cloud`) between two
//! existing shared roots (path or SAF) on the same device, with a
//! persisted manifest baseline, staged comparison (metadata first,
//! SHA-256 only for changed/ambiguous candidates), dry-run plans,
//! conflict policies that never silently overwrite, bounded history
//! and an in-engine interval scheduler (only while the foreground
//! service / server process lives; Android WorkManager is the UI
//! layer's job for waking a dead process).
//!
//! Sides: A = `source_root_id`, B = `dest_root_id`.
//! - `to_nodeva`: A -> B (into the NODEVA dest root)
//! - `from_nodeva`: B -> A
//! - `two_way`: both directions
//! `keep_local` means side A wins, `keep_remote` means side B wins.
//!
//! Layout: `manager` owns persisted state + run execution,
//! `comparator` scans and builds plans, `backend` abstracts path/SAF
//! roots, `manifest` is the per-pair JSONL baseline, `conflict`
//! holds pending-conflict records + naming, `scheduler` decides due
//! pairs, `protocol` holds wire DTO validation + replay nonces,
//! `routes` is the HTTP surface, `hash` is streaming SHA-256.

pub mod backend;
pub mod comparator;
pub mod conflict;
pub mod hash;
pub mod manager;
pub mod manifest;
pub mod protocol;
pub mod routes;
pub mod scheduler;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    ToNodeva,
    FromNodeva,
    TwoWay,
}

impl Direction {
    pub fn allows_a_to_b(&self) -> bool {
        matches!(self, Direction::ToNodeva | Direction::TwoWay)
    }
    pub fn allows_b_to_a(&self) -> bool {
        matches!(self, Direction::FromNodeva | Direction::TwoWay)
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Direction::ToNodeva => "to_nodeva",
            Direction::FromNodeva => "from_nodeva",
            Direction::TwoWay => "two_way",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    #[default]
    Ask,
    KeepLocal,
    KeepRemote,
    KeepBoth,
    Newest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeletionPolicy {
    /// Default: a deletion on one side never deletes the other side.
    #[default]
    Never,
    /// Opt-in: deletions propagate, and only in a run whose caller
    /// explicitly confirmed them (`confirm_deletions`) after a dry-run.
    Propagate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetworkRequirement {
    WifiOnly,
    Unmetered,
    Any,
    /// Local pair on this device: no network involved at all.
    #[default]
    LocalOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Schedule {
    #[default]
    Manual,
    #[serde(rename = "30m")]
    Every30m,
    #[serde(rename = "1h")]
    Every1h,
    #[serde(rename = "6h")]
    Every6h,
    Daily,
}

impl Schedule {
    pub fn interval_secs(&self) -> Option<i64> {
        match self {
            Schedule::Manual => None,
            Schedule::Every30m => Some(30 * 60),
            Schedule::Every1h => Some(3600),
            Schedule::Every6h => Some(6 * 3600),
            Schedule::Daily => Some(24 * 3600),
        }
    }
}

/// One sync pair. Persisted in `<data_dir>/cloud/state.json` (seeded
/// from `config.cloud.sync_pairs` on first run; after that the engine
/// state file is the source of truth and API CRUD mutates it).
/// Root refs are ids of existing shared roots (path or SAF).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncPair {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub source_root_id: String,
    #[serde(default)]
    pub dest_root_id: String,
    #[serde(default)]
    pub direction: Direction,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub conflict_policy: ConflictPolicy,
    #[serde(default)]
    pub deletion_policy: DeletionPolicy,
    #[serde(default)]
    pub network_requirement: NetworkRequirement,
    #[serde(default)]
    pub schedule: Schedule,
    #[serde(default)]
    pub last_sync_at: Option<i64>,
    /// never_run | ok | partial | conflict | error | cancelled | running
    #[serde(default = "default_last_status")]
    pub last_status: String,
}

fn default_true() -> bool {
    true
}
fn default_last_status() -> String {
    "never_run".to_string()
}

impl SyncPair {
    pub fn validate_shape(&self) -> Result<(), String> {
        if self.id.is_empty()
            || self.id.len() > 128
            || !self.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!("invalid sync pair id {:?}", self.id));
        }
        if self.name.trim().is_empty() || self.name.len() > 200 {
            return Err("sync pair name must be 1..=200 chars".into());
        }
        if self.source_root_id.trim().is_empty() || self.dest_root_id.trim().is_empty() {
            return Err("source_root_id and dest_root_id are required".into());
        }
        if self.source_root_id == self.dest_root_id {
            return Err("source and dest roots must differ (a root cannot sync onto itself)".into());
        }
        Ok(())
    }
}

/// Cloud section of the engine config. `sync_pairs` seeds first run;
/// `network_state` is supplied by Android (`wifi` | `unmetered` |
/// `metered` | `offline` | `unknown`) because the engine cannot see
/// the radio; the scheduler honours it, manual runs are explicit user
/// action and are not blocked by it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudConfig {
    #[serde(default)]
    pub sync_pairs: Vec<SyncPair>,
    #[serde(default = "default_network_state")]
    pub network_state: String,
    /// When true, sensitive mutations (start/resolve/delete pair)
    /// MUST carry a fresh X-Nodeva-Nonce + X-Nodeva-Timestamp.
    /// When false (default) the headers are enforced whenever sent.
    #[serde(default)]
    pub require_nonce: bool,
}

fn default_network_state() -> String {
    "unknown".to_string()
}

impl Default for CloudConfig {
    fn default() -> Self {
        Self { sync_pairs: Vec::new(), network_state: default_network_state(), require_nonce: false }
    }
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Opaque id: 128 bits of randomness, hex. Never derived from paths.
pub fn new_opaque_id() -> String {
    use rand::RngCore;
    let mut buf = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}
