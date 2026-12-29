//! Bounded thumbnail cache (Phase 3).
//!
//! Honest status: thumbnail *generation* is not implemented — decoding
//! images/video frames needs a heavy crate (`image` + codecs) that does
//! not fit the lightweight engine, so the API answers 501 and the web UI
//! shows a placeholder. What IS implemented, strictly, is the cache the
//! generator would use: max items + max bytes enforced on every insert
//! (LRU eviction), stale entries (older than 7 days or file missing)
//! removed on access, atomic writes via `.part` + rename, and `clear()`
//! on media-service stop. Cache files live in `thumbnail_cache_dir`
//! (Android app cache) or the OS temp dir — never inside a shared root.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

pub const STALE_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);

struct Entry {
    path: PathBuf,
    size: u64,
    created: SystemTime,
    last_used: u64, // monotonic counter for LRU order
}

struct Inner {
    entries: HashMap<String, Entry>,
    total_bytes: u64,
    tick: u64,
}

pub struct ThumbnailCache {
    dir: PathBuf,
    max_items: usize,
    max_bytes: u64,
    inner: Mutex<Inner>,
}

/// Stable cache key for a media id (FNV-1a; ids are opaque base64url,
/// the key only needs to be filesystem-safe and collision-resistant
/// enough for a cache).
pub fn cache_key(media_id: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in media_id.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

impl ThumbnailCache {
    pub fn new(dir: PathBuf, max_items: usize, max_bytes: u64) -> Self {
        Self {
            dir,
            max_items: max_items.max(1),
            max_bytes: max_bytes.max(1),
            inner: Mutex::new(Inner { entries: HashMap::new(), total_bytes: 0, tick: 0 }),
        }
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|i| i.entries.len()).unwrap_or(0)
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    pub fn total_bytes(&self) -> u64 {
        self.inner.lock().map(|i| i.total_bytes).unwrap_or(0)
    }

    /// Look up a cached thumbnail. Stale entries are removed and
    /// reported as a miss.
    pub fn get(&self, media_id: &str) -> Option<PathBuf> {
        let key = cache_key(media_id);
        let mut inner = self.inner.lock().ok()?;
        inner.tick += 1;
        let tick = inner.tick;
        let stale = match inner.entries.get(&key) {
            None => return None,
            Some(e) => {
                e.created.elapsed().map(|age| age > STALE_AFTER).unwrap_or(true)
                    || !e.path.is_file()
            }
        };
        if stale {
            if let Some(e) = inner.entries.remove(&key) {
                inner.total_bytes = inner.total_bytes.saturating_sub(e.size);
                let _ = std::fs::remove_file(&e.path);
            }
            return None;
        }
        let entry = inner.entries.get_mut(&key)?;
        entry.last_used = tick;
        Some(entry.path.clone())
    }

    /// Insert thumbnail bytes, evicting least-recently-used entries
    /// until both bounds hold. A single item larger than the byte bound
    /// is refused (not cached). Returns the cache file path.
    pub fn insert(&self, media_id: &str, bytes: &[u8]) -> Option<PathBuf> {
        if bytes.len() as u64 > self.max_bytes {
            return None;
        }
        std::fs::create_dir_all(&self.dir).ok()?;
        let key = cache_key(media_id);
        let path = self.dir.join(format!("{key}.thumb"));
        let part = self.dir.join(format!("{key}.thumb.part"));
        std::fs::write(&part, bytes).ok()?;
        std::fs::rename(&part, &path).ok()?;
        let mut inner = self.inner.lock().ok()?;
        inner.tick += 1;
        let tick = inner.tick;
        if let Some(old) = inner.entries.remove(&key) {
            inner.total_bytes = inner.total_bytes.saturating_sub(old.size);
        }
        inner.total_bytes += bytes.len() as u64;
        inner.entries.insert(
            key,
            Entry { path: path.clone(), size: bytes.len() as u64, created: SystemTime::now(), last_used: tick },
        );
        // Evict LRU until both bounds hold (never the just-inserted one
        // unless it alone breaks a bound, which insert already refused).
        while inner.entries.len() > self.max_items || inner.total_bytes > self.max_bytes {
            let victim = inner
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())?;
            if let Some(e) = inner.entries.remove(&victim) {
                inner.total_bytes = inner.total_bytes.saturating_sub(e.size);
                let _ = std::fs::remove_file(&e.path);
            }
        }
        Some(path)
    }

    /// Drop everything (media service stop releases its cache).
    pub fn clear(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            for (_, e) in inner.entries.drain() {
                let _ = std::fs::remove_file(&e.path);
            }
            inner.total_bytes = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache(max_items: usize, max_bytes: u64) -> (ThumbnailCache, PathBuf) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nodeva-thumb-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (ThumbnailCache::new(dir.clone(), max_items, max_bytes), dir)
    }

    #[test]
    fn bounds_are_strict_and_lru() {
        let (cache, dir) = temp_cache(2, 100);
        assert!(cache.insert("a", &[1u8; 40]).is_some());
        assert!(cache.insert("b", &[2u8; 40]).is_some());
        assert!(cache.get("a").is_some(), "touch a so b becomes LRU");
        assert!(cache.insert("c", &[3u8; 40]).is_some());
        assert_eq!(cache.len(), 2, "item bound");
        assert!(cache.total_bytes() <= 100, "byte bound");
        assert!(cache.get("b").is_none(), "LRU entry evicted");
        assert!(cache.get("a").is_some());
        assert!(cache.get("c").is_some());
        // Oversized single item refused.
        assert!(cache.insert("huge", &[0u8; 101]).is_none());
        assert_eq!(cache.len(), 2);
        // Byte bound evicts even under the item bound.
        let (cache2, dir2) = temp_cache(10, 50);
        cache2.insert("x", &[1u8; 30]).unwrap();
        cache2.insert("y", &[1u8; 30]).unwrap();
        assert_eq!(cache2.len(), 1);
        assert!(cache2.total_bytes() <= 50);
        cache.clear();
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.total_bytes(), 0);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[test]
    fn stale_and_missing_entries_are_removed() {
        let (cache, dir) = temp_cache(4, 1000);
        let path = cache.insert("gone", b"12345").unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(cache.get("gone").is_none(), "missing file = stale miss");
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.total_bytes(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
