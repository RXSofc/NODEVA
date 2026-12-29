use crate::auth::{LoginRateLimiter, SessionStore};
use crate::cloud::manager::CloudManager;
use crate::config::{Config, WebsiteConfig};
use crate::media::thumbnails::ThumbnailCache;
use crate::services::ServiceManager;
use crate::transfers::TransferManager;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Serialize)]
pub struct LogEntry {
    pub ts_unix: i64,
    pub level: String,   // info | warn | error
    pub service: String, // engine | auth | files | api
    pub message: String, // never contains passwords or tokens
}

pub struct AppState {
    pub config: Config,
    pub sessions: Mutex<SessionStore>,
    pub rate_limiter: Mutex<LoginRateLimiter>,
    pub logs: Mutex<VecDeque<LogEntry>>,
    pub started_at: Instant,
    /// Central upload/download/copy transfer registry + semaphore.
    pub transfers: Arc<TransferManager>,
    /// Phase 3 service lifecycle/counters (shared listener route gating).
    pub services: Arc<ServiceManager>,
    /// Runtime website list: starts as `config.websites`, mutated by the
    /// sites CRUD API. NOT persisted by the engine — Android persistence
    /// (the config it passes at next start) is the restart source.
    pub websites: Mutex<Vec<WebsiteConfig>>,
    /// Bounded thumbnail cache (generation currently unavailable, 501).
    pub thumbnail_cache: Arc<ThumbnailCache>,
    /// Phase 4 Personal Cloud sync manager (pairs/conflicts/history).
    pub cloud: Arc<CloudManager>,
    pub active_requests: AtomicUsize,
    pub total_requests: AtomicUsize,
    /// Phase 6: TLS listener facts when `tls_enabled` (set by
    /// `start_server` before the accept loop starts; `None` = HTTP
    /// only). Surfaced in the status API with the cert fingerprint.
    pub tls: Mutex<Option<crate::tls::TlsRuntime>>,
    /// Phase 6: bounds concurrent Argon2 login verifications.
    /// Without it, an attacker could run `max_connections` parallel
    /// guesses (each 19 MiB / ~50 ms) and the per-IP failure counter
    /// would only be recorded after the fact. Excess logins get 429.
    pub login_permits: Arc<tokio::sync::Semaphore>,
    /// Phase 6 backup import: the imported config (password hash
    /// preserved) whose static fields take effect on next restart.
    /// Runtime-mutable parts (websites/services/sync pairs) are
    /// applied immediately; export reflects this pending config so
    /// export -> import -> export round-trips.
    pub pending_config: Mutex<Option<Config>>,
}

pub type SharedState = Arc<AppState>;

impl AppState {
    pub fn new(config: Config) -> SharedState {
        let transfers = TransferManager::new(
            config
                .perf
                .effective_max_concurrent_transfers(
                    config.max_concurrent_transfers,
                    crate::perf::thermal_level(),
                ),
        );
        let services = ServiceManager::new(&config);
        let websites = Mutex::new(normalize_websites(config.websites.clone()));
        let (thumb_items, thumb_bytes) = config.perf.effective_thumbnail_caps(
            config.media.thumbnail_cache_max_items,
            config.media.thumbnail_cache_max_bytes,
        );
        let thumbnail_cache = Arc::new(ThumbnailCache::new(
            config.thumbnail_cache_path(),
            thumb_items,
            thumb_bytes,
        ));
        let cloud = CloudManager::new(&config);
        Arc::new(Self {
            config,
            cloud,
            transfers,
            services,
            websites,
            thumbnail_cache,
            sessions: Mutex::new(SessionStore::default()),
            rate_limiter: Mutex::new(LoginRateLimiter::default()),
            logs: Mutex::new(VecDeque::with_capacity(512)),
            started_at: Instant::now(),
            active_requests: AtomicUsize::new(0),
            total_requests: AtomicUsize::new(0),
            tls: Mutex::new(None),
            login_permits: Arc::new(tokio::sync::Semaphore::new(2)),
            pending_config: Mutex::new(None),
        })
    }

    pub fn log(&self, level: &str, service: &str, message: impl Into<String>) {
        // Phase 5 log-level filter (Lite raises info -> warn): filtered
        // entries are dropped before allocation of the entry strings.
        if !self.config.perf.log_enabled(level) {
            return;
        }
        let entry = LogEntry {
            ts_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            level: level.to_string(),
            service: service.to_string(),
            message: message.into(),
        };
        if let Ok(mut logs) = self.logs.lock() {
            if logs.len() >= 512 {
                logs.pop_front();
            }
            logs.push_back(entry);
        }
    }

    /// TLS status block for `/api/v1/status` + JNI `status_json`:
    /// enabled/port/fingerprint plus the explicit cleartext-HTTP
    /// warning when LAN HTTP is exposed alongside (or instead of) TLS.
    pub fn tls_status_json(&self) -> serde_json::Value {
        let runtime = self.tls.lock().ok().and_then(|t| t.clone());
        let warning = if self.config.lan_enabled {
            Some(
                "HTTP on the LAN is cleartext: credentials and files sent over http:// can be read by anyone on the network. Prefer https:// when TLS is enabled.",
            )
        } else {
            None
        };
        match runtime {
            Some(t) => serde_json::json!({
                "enabled": true,
                "port": t.port,
                "fingerprint_sha256": t.fingerprint_sha256,
                "self_signed": true,
                "http_warning": warning,
            }),
            None => serde_json::json!({
                "enabled": false,
                "port": self.config.tls_port,
                "fingerprint_sha256": null,
                "self_signed": true,
                "http_warning": warning,
            }),
        }
    }

    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    pub fn active_sessions(&self) -> usize {
        self.sessions.lock().map(|mut s| s.active_count()).unwrap_or(0)
    }

    pub fn inc_active(&self) {
        self.active_requests.fetch_add(1, Ordering::Relaxed);
        self.total_requests.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dec_active(&self) {
        self.active_requests.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn websites_snapshot(&self) -> Vec<WebsiteConfig> {
        self.websites.lock().map(|w| w.clone()).unwrap_or_default()
    }

    /// Thumbnails serve only when configured AND thermal < 3.
    pub fn thumbnails_effective(&self) -> bool {
        self.config
            .perf
            .thumbnails_effective(self.config.media.thumbnails_enabled, crate::perf::thermal_level())
    }

    /// Apply a thermal level to live policy (transfer limit). The
    /// level itself is stored process-globally in `perf`.
    pub fn apply_thermal_level(&self, level: i32) {
        self.transfers.set_limit(
            self.config
                .perf
                .effective_max_concurrent_transfers(self.config.max_concurrent_transfers, level),
        );
    }

    /// Phase 5 diagnostics payload (contract shape; shared by
    /// `GET /api/v1/diagnostics` and the `diagnostics` field of the
    /// JNI `status_json`). Thread/FD/RSS are measured from
    /// `/proc/self` on Linux/Android, `null` elsewhere. No
    /// per-service RAM: one shared process cannot attribute it.
    pub fn diagnostics_json(&self) -> serde_json::Value {
        let thermal = crate::perf::thermal_level();
        let proc = crate::perf::proc_stats();
        let perf = &self.config.perf;
        serde_json::json!({
            "uptime_secs": self.uptime_secs(),
            "engine_state": "running",
            "active_connections": self.active_requests.load(Ordering::Relaxed),
            "active_transfers": self.transfers.active_count(),
            "active_services": self.services.running_ids(),
            "thread_count": proc.thread_count,
            "open_fds": proc.open_fds,
            "rss_bytes": proc.rss_bytes,
            "cache": {
                "thumbnail_items": self.thumbnail_cache.len(),
                "thumbnail_bytes": self.thumbnail_cache.total_bytes(),
                "thumbnail_max_bytes": self.thumbnail_cache.max_bytes(),
            },
            "sync_queue": self.cloud.active_run_count(),
            "thermal_level": thermal,
            "lite_mode": perf.lite_mode,
            "effective": {
                "worker_threads": perf.effective_worker_threads(),
                "transfer_buffer_bytes": perf.effective_transfer_buffer_bytes(),
                "max_concurrent_transfers": perf.effective_max_concurrent_transfers(
                    self.config.max_concurrent_transfers, thermal),
            },
            "measured_vs_estimate": "thread_count/open_fds/rss_bytes measured from /proc/self (null when unavailable); counts are live engine counters; per-service RAM is not measurable in one shared process and is not estimated",
            // Extra context beyond the contract minimum.
            "version": env!("CARGO_PKG_VERSION"),
            "log_level": perf.effective_log_level(),
            "max_blocking_threads": perf.effective_max_blocking_threads(),
            "diagnostics_interval_secs": perf.diagnostics_interval_secs,
            "thumbnails_effective_enabled": self.thumbnails_effective(),
            "sync_scheduler_delayed": crate::perf::scheduler_delayed(thermal),
        })
    }

    /// Start/stop one service with its AppState-level side effects.
    /// Shared by the HTTP API and the JNI/lib surface so both behave
    /// identically. Stop semantics: new connections to the service's
    /// routes get 503; file_server stop also cancels active transfers,
    /// media stop clears the thumbnail cache. Other services (and the
    /// shared listener) keep running. `api` stop deliberately leaves
    /// auth/health/service-control reachable (see api.rs routing).
    pub fn service_action(&self, id: &str, action: &str) -> Result<serde_json::Value, String> {
        if !self.services.is_known(id) {
            return Err(format!("unknown service {id:?}"));
        }
        let snapshot = match action {
            "start" => self.services.start(id)?,
            "stop" => {
                let snapshot = self.services.stop(id)?;
                match id {
                    "file_server" => {
                        for t in self.transfers.list() {
                            if t.status == "active" {
                                self.transfers.cancel(&t.id);
                            }
                        }
                    }
                    "media" => self.thumbnail_cache.clear(),
                    // Cloud stop: cancel active syncs + release nonces;
                    // routes then answer 503 via the service gate.
                    "cloud" => self.cloud.cancel_all(),
                    _ => {}
                }
                snapshot
            }
            other => return Err(format!("unknown action {other:?}: expected start|stop")),
        };
        self.log("info", "services", format!("service {id} {action} -> {}", snapshot["status"]));
        Ok(snapshot)
    }
}

/// Back-fill blank site ids/names from the slug (config may omit them).
pub fn normalize_websites(mut sites: Vec<WebsiteConfig>) -> Vec<WebsiteConfig> {
    for (i, site) in sites.iter_mut().enumerate() {
        if site.id.trim().is_empty() {
            site.id = format!("site{}", i + 1);
        }
        if site.name.trim().is_empty() {
            site.name = site.slug.clone();
        }
    }
    sites
}
