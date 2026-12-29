//! Phase 5 performance policy: `perf` config section, Lite mode,
//! thermal throttling gate, and measured process diagnostics.
//!
//! Contract (Android child builds against this):
//! ```json
//! "perf": {"lite_mode": false, "worker_threads": 0,
//!          "transfer_buffer_kib": 0, "diagnostics_interval_secs": 0,
//!          "log_level": "info"}
//! ```
//! Every field is optional with a safe default; pre-Phase-5 configs
//! (no `perf` object at all) keep working unchanged. `0` means auto.
//!
//! Thermal level is process-global (one engine per process): Android
//! pushes `PowerManager` thermal status via JNI
//! `nativeSetThermalLevel`. Policy: level >= 2 halves the effective
//! concurrent-transfer limit (ceil, min 1); level >= 3 additionally
//! skips sync-scheduler ticks and disables thumbnails effectively.
//! The server itself is never shut down by thermal policy.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicI32, Ordering};

/// Auto buffer defaults, chosen from the Phase 5 VM matrix
/// (docs/PERFORMANCE.md): 128 KiB beat 64 KiB by ~40% throughput at
/// ~30% less CPU with no measurable RSS change; 256 KiB gained less
/// and costs 256 KiB per concurrent transfer. Lite keeps 64 KiB
/// (concurrency already capped at 2, so worst case 128 KiB total).
pub const DEFAULT_TRANSFER_BUFFER_BYTES: usize = 128 * 1024;
pub const LITE_TRANSFER_BUFFER_BYTES: usize = 64 * 1024;
pub const AUTO_WORKER_THREADS: usize = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfConfig {
    /// Lite mode: 1 worker thread, max 2 concurrent transfers,
    /// thumbnail cache caps /4, log warn+, scheduler tick x5 and at
    /// most one scheduled sync at a time, smaller auto buffer.
    #[serde(default)]
    pub lite_mode: bool,
    /// Tokio worker threads. 0 = auto (2; 1 in Lite). Clamped 1..=4.
    #[serde(default)]
    pub worker_threads: usize,
    /// Streaming/copy/hash buffer, KiB. 0 = auto (128 KiB; 64 KiB in
    /// Lite). Effective value clamped to 8..=512 KiB.
    #[serde(default)]
    pub transfer_buffer_kib: usize,
    /// Seconds between diagnostics summary log lines. 0 = off
    /// (default: no periodic wakeups).
    #[serde(default)]
    pub diagnostics_interval_secs: u64,
    /// Minimum log level kept in the in-memory log: info|warn|error.
    /// Lite mode raises info to warn.
    #[serde(default = "default_log_level")]
    pub log_level: String,
}

fn default_log_level() -> String {
    "info".to_string()
}

impl Default for PerfConfig {
    fn default() -> Self {
        Self {
            lite_mode: false,
            worker_threads: 0,
            transfer_buffer_kib: 0,
            diagnostics_interval_secs: 0,
            log_level: default_log_level(),
        }
    }
}

pub fn log_rank(level: &str) -> u8 {
    match level {
        "error" => 2,
        "warn" => 1,
        _ => 0, // info and anything unknown
    }
}

impl PerfConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.log_level.as_str(), "info" | "warn" | "error") {
            return Err(format!(
                "perf.log_level must be info|warn|error, got {:?}",
                self.log_level
            ));
        }
        if self.worker_threads > 64 {
            return Err("perf.worker_threads must be 0..=64 (0=auto)".into());
        }
        if self.transfer_buffer_kib > 4096 {
            return Err("perf.transfer_buffer_kib must be 0..=4096 (0=auto)".into());
        }
        if self.diagnostics_interval_secs > 86_400 {
            return Err("perf.diagnostics_interval_secs must be 0..=86400".into());
        }
        Ok(())
    }

    pub fn effective_worker_threads(&self) -> usize {
        if self.lite_mode {
            return 1;
        }
        if self.worker_threads == 0 {
            AUTO_WORKER_THREADS
        } else {
            self.worker_threads.clamp(1, 4)
        }
    }

    /// Bounded Tokio blocking pool (SAF JNI calls, sync runs, Argon2).
    /// Tokio's own default is 512 threads; that is never right here.
    pub fn effective_max_blocking_threads(&self) -> usize {
        if self.lite_mode { 4 } else { 8 }
    }

    pub fn effective_transfer_buffer_bytes(&self) -> usize {
        if self.transfer_buffer_kib == 0 {
            if self.lite_mode {
                LITE_TRANSFER_BUFFER_BYTES
            } else {
                DEFAULT_TRANSFER_BUFFER_BYTES
            }
        } else {
            self.transfer_buffer_kib.clamp(8, 512) * 1024
        }
    }

    /// Effective concurrent-transfer limit given the configured max
    /// and the current thermal level. Lite caps at 2; thermal >= 2
    /// halves (ceil, min 1). In-flight transfers are never killed;
    /// this only gates new acquires.
    pub fn effective_max_concurrent_transfers(&self, configured: usize, thermal: i32) -> usize {
        let mut eff = configured.max(1);
        if self.lite_mode {
            eff = eff.min(2);
        }
        if thermal >= 2 {
            eff = eff.div_ceil(2).max(1);
        }
        eff
    }

    pub fn effective_log_level(&self) -> &'static str {
        if self.lite_mode && self.log_level == "info" {
            "warn"
        } else {
            match self.log_level.as_str() {
                "warn" => "warn",
                "error" => "error",
                _ => "info",
            }
        }
    }

    pub fn log_enabled(&self, level: &str) -> bool {
        log_rank(level) >= log_rank(self.effective_log_level())
    }

    /// Sync scheduler tick: 60s normally, 300s in Lite (x5).
    pub fn scheduler_tick_secs(&self) -> u64 {
        if self.lite_mode {
            crate::cloud::scheduler::TICK_SECS * 5
        } else {
            crate::cloud::scheduler::TICK_SECS
        }
    }

    /// Thumbnail cache caps after Lite policy (/4, min 1 item).
    pub fn effective_thumbnail_caps(&self, max_items: usize, max_bytes: u64) -> (usize, u64) {
        if self.lite_mode {
            ((max_items / 4).max(1), (max_bytes / 4).max(1))
        } else {
            (max_items, max_bytes)
        }
    }

    /// Thumbnails effectively serve only when enabled in media config
    /// AND thermal level < 3.
    pub fn thumbnails_effective(&self, configured_enabled: bool, thermal: i32) -> bool {
        configured_enabled && thermal < 3
    }
}

// ---------- thermal level (process-global) ----------

static THERMAL_LEVEL: AtomicI32 = AtomicI32::new(0);

pub fn thermal_level() -> i32 {
    THERMAL_LEVEL.load(Ordering::Relaxed)
}

/// Store a thermal level (Android `PowerManager` thermal status
/// 0..=6; clamped). Returns the stored value. Takes effect for new
/// transfer acquires, the next scheduler tick, and thumbnail serving;
/// never stops the server or in-flight transfers.
pub fn set_thermal_level(level: i32) -> i32 {
    let clamped = level.clamp(0, 6);
    THERMAL_LEVEL.store(clamped, Ordering::Relaxed);
    clamped
}

/// Scheduler ticks are skipped (delayed to the next tick) at
/// thermal level >= 3.
pub fn scheduler_delayed(thermal: i32) -> bool {
    thermal >= 3
}

// ---------- measured process stats ----------

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcStats {
    pub thread_count: Option<u64>,
    pub open_fds: Option<u64>,
    pub rss_bytes: Option<u64>,
}

/// Measured (never estimated) process stats from `/proc/self` on
/// Linux/Android; all `None` elsewhere. RSS is the whole process —
/// per-service RAM is not measurable in a shared process and is
/// deliberately not reported.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn proc_stats() -> ProcStats {
    let mut stats = ProcStats::default();
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Threads:") {
                stats.thread_count = rest.trim().parse().ok();
            } else if let Some(rest) = line.strip_prefix("VmRSS:") {
                // "VmRSS:   12345 kB"
                if let Some(kb) = rest.split_whitespace().next() {
                    stats.rss_bytes = kb.parse::<u64>().ok().map(|v| v * 1024);
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir("/proc/self/fd") {
        stats.open_fds = Some(entries.count() as u64);
    }
    stats
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn proc_stats() -> ProcStats {
    ProcStats::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_old_config() {
        let p: PerfConfig = serde_json::from_str("{}").unwrap();
        assert!(!p.lite_mode);
        assert_eq!(p.effective_worker_threads(), 2);
        assert_eq!(p.effective_transfer_buffer_bytes(), 128 * 1024);
        assert_eq!(p.effective_max_blocking_threads(), 8);
        assert_eq!(p.effective_log_level(), "info");
        assert_eq!(p.scheduler_tick_secs(), 60);
        assert!(p.validate().is_ok());
    }

    #[test]
    fn lite_and_clamps() {
        let lite: PerfConfig =
            serde_json::from_str(r#"{"lite_mode":true,"worker_threads":4}"#).unwrap();
        assert_eq!(lite.effective_worker_threads(), 1, "lite wins over explicit");
        assert_eq!(lite.effective_transfer_buffer_bytes(), 64 * 1024);
        assert_eq!(lite.effective_max_blocking_threads(), 4);
        assert_eq!(lite.effective_log_level(), "warn");
        assert_eq!(lite.scheduler_tick_secs(), 300);
        assert_eq!(lite.effective_thumbnail_caps(128, 8 * 1024 * 1024), (32, 2 * 1024 * 1024));
        assert_eq!(lite.effective_max_concurrent_transfers(4, 0), 2);
        let p: PerfConfig =
            serde_json::from_str(r#"{"worker_threads":99,"transfer_buffer_kib":1}"#).unwrap();
        assert_eq!(p.effective_worker_threads(), 4, "clamped");
        assert_eq!(p.effective_transfer_buffer_bytes(), 8 * 1024, "clamped low");
        let p: PerfConfig = serde_json::from_str(r#"{"transfer_buffer_kib":4096}"#).unwrap();
        assert_eq!(p.effective_transfer_buffer_bytes(), 512 * 1024, "clamped high");
        assert!(serde_json::from_str::<PerfConfig>(r#"{"log_level":"debug"}"#)
            .unwrap()
            .validate()
            .is_err());
    }

    #[test]
    fn thermal_policy() {
        let p = PerfConfig::default();
        assert_eq!(p.effective_max_concurrent_transfers(4, 0), 4);
        assert_eq!(p.effective_max_concurrent_transfers(4, 1), 4);
        assert_eq!(p.effective_max_concurrent_transfers(4, 2), 2);
        assert_eq!(p.effective_max_concurrent_transfers(5, 3), 3, "ceil(5/2)");
        assert_eq!(p.effective_max_concurrent_transfers(1, 6), 1, "min 1");
        let lite = PerfConfig { lite_mode: true, ..Default::default() };
        assert_eq!(lite.effective_max_concurrent_transfers(4, 2), 1, "lite 2 then halved");
        assert!(p.thumbnails_effective(true, 2));
        assert!(!p.thumbnails_effective(true, 3));
        assert!(!scheduler_delayed(2));
        assert!(scheduler_delayed(3));
        // Global store clamps; reset for other tests.
        assert_eq!(set_thermal_level(99), 6);
        assert_eq!(thermal_level(), 6);
        assert_eq!(set_thermal_level(-1), 0);
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn proc_stats_measured_on_linux() {
        let s = proc_stats();
        assert!(s.thread_count.unwrap_or(0) >= 1);
        assert!(s.rss_bytes.unwrap_or(0) > 0);
        assert!(s.open_fds.unwrap_or(0) >= 3);
    }
}
