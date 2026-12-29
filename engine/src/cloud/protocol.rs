//! Wire-protocol helpers for the sync API (see docs/SYNC-PROTOCOL.md):
//! replay-protection nonces and request DTOs.

use serde::Deserialize;
use std::collections::HashMap;

/// Accepted clock window for `X-Nodeva-Timestamp` (unix seconds).
pub const NONCE_WINDOW_SECS: i64 = 300;
const MAX_NONCES: usize = 1024;

/// Bounded replay cache: a nonce may be used once inside its window.
/// Entries expire with the window; the cache is hard-capped.
#[derive(Default)]
pub struct NonceCache {
    seen: HashMap<String, i64>, // nonce -> expiry unix
}

impl NonceCache {
    /// Validate + record a nonce. `Err(code)` on stale timestamp or reuse.
    pub fn check_and_record(
        &mut self,
        nonce: &str,
        timestamp: i64,
        now: i64,
    ) -> Result<(), &'static str> {
        if nonce.is_empty() || nonce.len() > 128 {
            return Err("invalid_nonce");
        }
        if (now - timestamp).abs() > NONCE_WINDOW_SECS {
            return Err("stale_timestamp");
        }
        self.seen.retain(|_, expiry| *expiry > now);
        if self.seen.contains_key(nonce) {
            return Err("nonce_reuse");
        }
        if self.seen.len() >= MAX_NONCES {
            // Fail closed rather than evicting live nonces.
            return Err("nonce_cache_full");
        }
        self.seen.insert(nonce.to_string(), now + NONCE_WINDOW_SECS);
        Ok(())
    }

    pub fn clear(&mut self) {
        self.seen.clear();
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct StartSyncBody {
    #[serde(default)]
    pub dry_run: bool,
    /// Required for any deletion to actually happen; the caller must
    /// have shown the dry-run plan first.
    #[serde(default)]
    pub confirm_deletions: bool,
    /// Block until the run finishes (scripts/tests); default is
    /// 202 + poll cloud status.
    #[serde(default)]
    pub wait: bool,
}

#[derive(Debug, Deserialize)]
pub struct ResolveBody {
    /// keep_local | keep_remote | keep_both
    pub resolution: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonce_replay_and_window() {
        let mut cache = NonceCache::default();
        assert!(cache.check_and_record("n1", 1000, 1000).is_ok());
        assert_eq!(cache.check_and_record("n1", 1000, 1001), Err("nonce_reuse"));
        assert!(cache.check_and_record("n2", 1000, 1001).is_ok());
        assert_eq!(cache.check_and_record("n3", 1000, 1000 + 301), Err("stale_timestamp"));
        assert_eq!(cache.check_and_record("", 1000, 1000), Err("invalid_nonce"));
        // After expiry the same nonce value is acceptable again.
        assert!(cache.check_and_record("n1", 2000, 2000).is_ok());
    }
}
