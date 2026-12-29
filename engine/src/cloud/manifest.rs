//! Per-pair sync manifest: the last-verified baseline both sides are
//! compared against.
//!
//! Format: JSONL at `<data_dir>/cloud/manifests/<pair_id>.jsonl`.
//! Line 1 is a header `{"version":1,"pair_id":...,"updated_at":...}`,
//! each following line is one entry. JSONL (not a database) because:
//! no new dependency, human-inspectable/repairable, streamable line
//! by line with a bounded line size, and diff-friendly. It stores
//! only relative path + size + mtime + SHA-256 + state — never file
//! contents, never secrets, never absolute paths or tree URIs.
//!
//! Writes are atomic (tmp file in the same directory + fsync +
//! rename). Reads validate every line; a corrupt manifest is a hard
//! error (`manifest_corrupt`) and is NEVER silently overwritten —
//! sync aborts so a human can inspect/repair or delete it (deleting
//! it makes the next run a first sync with conflict detection).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

pub const MANIFEST_VERSION: u32 = 1;
pub const MAX_MANIFEST_ENTRIES: usize = 200_000;
const MAX_LINE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ManifestEntry {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    /// Common hash when both sides agree; side hashes below when diverged.
    pub hash: String,
    /// synced | diverged | kept_both | delete_suppressed
    pub state: String,
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a_mtime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_mtime: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_hash: Option<String>,
}

impl ManifestEntry {
    pub fn synced(path: &str, size: u64, mtime: i64, hash: String, a_mtime: i64, b_mtime: i64) -> Self {
        Self {
            path: path.to_string(),
            size,
            mtime,
            hash,
            state: "synced".into(),
            version: 1,
            a_size: Some(size),
            b_size: Some(size),
            a_mtime: Some(a_mtime),
            b_mtime: Some(b_mtime),
            a_hash: None,
            b_hash: None,
        }
    }
    pub fn side_size(&self, is_a: bool) -> u64 {
        if is_a { self.a_size.unwrap_or(self.size) } else { self.b_size.unwrap_or(self.size) }
    }
    pub fn side_mtime(&self, is_a: bool) -> i64 {
        if is_a { self.a_mtime.unwrap_or(self.mtime) } else { self.b_mtime.unwrap_or(self.mtime) }
    }
    pub fn side_hash(&self, is_a: bool) -> &str {
        let side = if is_a { &self.a_hash } else { &self.b_hash };
        side.as_deref().unwrap_or(&self.hash)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Header {
    version: u32,
    pair_id: String,
    updated_at: i64,
}

#[derive(Debug)]
pub struct ManifestError {
    pub code: &'static str,
    pub message: String,
}

impl ManifestError {
    fn corrupt(msg: impl Into<String>) -> Self {
        Self { code: "manifest_corrupt", message: msg.into() }
    }
    fn io(e: std::io::Error) -> Self {
        Self { code: "manifest_io", message: e.to_string() }
    }
}

pub fn manifest_path(data_dir: &Path, pair_id: &str) -> PathBuf {
    data_dir.join("cloud").join("manifests").join(format!("{pair_id}.jsonl"))
}

/// Load a manifest. Missing file = empty baseline (first sync).
/// Corrupt file = Err, caller must abort without overwriting.
pub fn load(data_dir: &Path, pair_id: &str) -> Result<BTreeMap<String, ManifestEntry>, ManifestError> {
    let path = manifest_path(data_dir, pair_id);
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(ManifestError::io(e)),
    };
    let mut entries = BTreeMap::new();
    let reader = BufReader::with_capacity(64 * 1024, file);
    for (idx, line) in reader.lines().enumerate() {
        let line = line.map_err(ManifestError::io)?;
        if line.len() > MAX_LINE_BYTES {
            return Err(ManifestError::corrupt(format!("manifest line {} too long", idx + 1)));
        }
        if line.trim().is_empty() {
            continue;
        }
        if idx == 0 {
            let header: Header = serde_json::from_str(&line)
                .map_err(|e| ManifestError::corrupt(format!("bad manifest header: {e}")))?;
            if header.version != MANIFEST_VERSION {
                return Err(ManifestError::corrupt(format!(
                    "unsupported manifest version {}",
                    header.version
                )));
            }
            if header.pair_id != pair_id {
                return Err(ManifestError::corrupt("manifest pair_id mismatch"));
            }
            continue;
        }
        if entries.len() >= MAX_MANIFEST_ENTRIES {
            return Err(ManifestError::corrupt("manifest entry cap exceeded"));
        }
        let entry: ManifestEntry = serde_json::from_str(&line)
            .map_err(|e| ManifestError::corrupt(format!("bad manifest entry line {}: {e}", idx + 1)))?;
        validate_entry(&entry)?;
        if entries.insert(entry.path.clone(), entry).is_some() {
            return Err(ManifestError::corrupt("duplicate manifest path"));
        }
    }
    Ok(entries)
}

fn validate_entry(e: &ManifestEntry) -> Result<(), ManifestError> {
    if e.path.is_empty()
        || e.path.starts_with('/')
        || e.path.split('/').any(|s| s.is_empty() || s == "." || s == "..")
    {
        return Err(ManifestError::corrupt(format!("invalid manifest path {:?}", e.path)));
    }
    let hash_ok = |h: &str| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit());
    if !hash_ok(&e.hash)
        || e.a_hash.as_deref().map(|h| !hash_ok(h)).unwrap_or(false)
        || e.b_hash.as_deref().map(|h| !hash_ok(h)).unwrap_or(false)
    {
        return Err(ManifestError::corrupt(format!("invalid hash for {:?}", e.path)));
    }
    if !matches!(e.state.as_str(), "synced" | "diverged" | "kept_both" | "delete_suppressed") {
        return Err(ManifestError::corrupt(format!("invalid state {:?} for {:?}", e.state, e.path)));
    }
    Ok(())
}

/// Atomically persist the whole manifest (tmp + fsync + rename).
/// Only ever called with entries verified in this run merged over the
/// loaded baseline, so an interrupted run leaves the previous file
/// intact and still consistent.
pub fn store(
    data_dir: &Path,
    pair_id: &str,
    entries: &BTreeMap<String, ManifestEntry>,
) -> Result<(), ManifestError> {
    let path = manifest_path(data_dir, pair_id);
    let dir = path.parent().expect("manifest parent");
    std::fs::create_dir_all(dir).map_err(ManifestError::io)?;
    let tmp = dir.join(format!(".{pair_id}.jsonl.tmp"));
    {
        let mut f = std::fs::File::create(&tmp).map_err(ManifestError::io)?;
        let header = Header { version: MANIFEST_VERSION, pair_id: pair_id.to_string(), updated_at: super::now_unix() };
        writeln!(f, "{}", serde_json::to_string(&header).unwrap()).map_err(ManifestError::io)?;
        for entry in entries.values() {
            writeln!(f, "{}", serde_json::to_string(entry).unwrap()).map_err(ManifestError::io)?;
        }
        f.sync_all().map_err(ManifestError::io)?;
    }
    std::fs::rename(&tmp, &path).map_err(ManifestError::io)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static C: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nodeva-manifest-{}-{tag}-{}",
            std::process::id(),
            C.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn roundtrip_and_missing() {
        let dir = temp_dir("rt");
        assert!(load(&dir, "pair1").unwrap().is_empty(), "missing = first sync");
        let mut map = BTreeMap::new();
        map.insert(
            "a/b.txt".to_string(),
            ManifestEntry::synced("a/b.txt", 3, 100, "a".repeat(64), 100, 101),
        );
        store(&dir, "pair1", &map).unwrap();
        let loaded = load(&dir, "pair1").unwrap();
        assert_eq!(loaded, map);
        assert_eq!(loaded["a/b.txt"].side_mtime(false), 101);
    }

    #[test]
    fn corrupt_manifest_is_error_not_overwrite() {
        let dir = temp_dir("corrupt");
        let path = manifest_path(&dir, "pair1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for bad in [
            "not json\n",
            "{\"version\":99,\"pair_id\":\"pair1\",\"updated_at\":0}\n",
            "{\"version\":1,\"pair_id\":\"other\",\"updated_at\":0}\n",
            "{\"version\":1,\"pair_id\":\"pair1\",\"updated_at\":0}\n{\"path\":\"../evil\",\"size\":1,\"mtime\":0,\"hash\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"state\":\"synced\",\"version\":1}\n",
            "{\"version\":1,\"pair_id\":\"pair1\",\"updated_at\":0}\n{\"path\":\"x\",\"size\":1,\"mtime\":0,\"hash\":\"zz\",\"state\":\"synced\",\"version\":1}\n",
        ] {
            std::fs::write(&path, bad).unwrap();
            let err = load(&dir, "pair1").unwrap_err();
            assert_eq!(err.code, "manifest_corrupt", "input: {bad}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad, "file untouched");
        }
    }
}
