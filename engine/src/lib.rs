//! NODEVA engine — lightweight self-hosted home server core.
//!
//! Phase 1: HTTP server (Axum/Tokio), Argon2id auth with sessions and
//! login rate limiting, sandboxed file server with streaming download
//! (HTTP Range), streaming upload, and an embedded vanilla web admin UI.
//! Phase 2: multi-root sharing (path + Android SAF), opaque file ids,
//! CSRF-protected cookie mutations, a central transfer manager with
//! concurrency limit + cancellation, and the `/api/v1/*` REST API.
//! Legacy `/api/*` endpoints keep working.
//! Phase 3: service manager (6 services incl. Phase 4 `cloud`),
//! websites, media. Phase 4: Personal Cloud sync between shared
//! roots (manifest baseline, dry-run, conflict policies, scheduler).
//! The same crate builds as a standalone binary (development/testing)
//! and as a cdylib loaded by the Android app through JNI.

pub mod api;
pub mod backup;
pub mod cloud;
pub mod auth;
pub mod config;
pub mod files;
pub mod ids;
pub mod media;
pub mod perf;
pub mod saf;
pub mod services;
pub mod state;
pub mod tls;
pub mod transfers;
pub mod websites;

#[cfg(target_os = "android")]
pub mod jni_bridge;

use config::Config;
use state::AppState;
use std::sync::Mutex;
use tokio::sync::oneshot;

pub struct RunningServer {
    pub state: state::SharedState,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

static SERVER: Mutex<Option<RunningServer>> = Mutex::new(None);

/// Start the server on a dedicated thread with a small Tokio runtime.
/// Phase 5: worker threads from `perf` (auto 2, Lite 1, clamp 1..=4)
/// and a bounded blocking pool (8, Lite 4) instead of Tokio's
/// 512-thread default.
pub fn start_server(config: Config) -> Result<String, String> {
    config.validate()?;
    // Legacy root_dir is created on demand (Phase 1 behaviour). Explicit
    // shared_roots are user-picked folders / SAF trees: never auto-create
    // them, a missing one simply reports available=false.
    if config.shared_roots.is_empty() && !config.root_dir.as_os_str().is_empty() {
        std::fs::create_dir_all(&config.root_dir).map_err(|e| format!("root_dir: {e}"))?;
    }
    // Startup cleanup: a previous process killed mid-upload can leave
    // "<name>.part" temp files. No transfer is active before start, so
    // removing stale .part files in path roots is safe (bounded walk).
    for root in config.effective_roots() {
        if root.kind == config::RootKind::Path {
            if let Some(path) = &root.path {
                cleanup_stale_parts(path, 0);
            }
        }
    }
    let mut guard = SERVER.lock().map_err(|_| "server lock poisoned")?;
    if guard.is_some() {
        return Err("server already running".into());
    }
    let state = AppState::new(config.clone());
    // Phase 6 TLS: load/generate the self-signed cert before spawning
    // so a corrupt pair fails start_server synchronously with a clear
    // error instead of a half-started HTTP-only server.
    let tls_setup = if config.tls_enabled {
        match tls::setup(&config.data_dir_path(), config.tls_port) {
            Ok(setup) => {
                if let Ok(mut slot) = state.tls.lock() {
                    *slot = Some(setup.runtime.clone());
                }
                Some(setup)
            }
            Err(e) => return Err(e),
        }
    } else {
        None
    };
    let workers = config.perf.effective_worker_threads();
    let max_blocking = config.perf.effective_max_blocking_threads();
    let tick_secs = config.perf.scheduler_tick_secs();
    let diagnostics_interval = config.perf.diagnostics_interval_secs;
    let (tx, rx) = oneshot::channel::<()>();
    let bind = config.bind_addr();
    let tls_bind = config.tls_bind_addr();
    let state_for_thread = state.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let thread = std::thread::Builder::new()
        .name("nodeva-engine".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(workers)
                .max_blocking_threads(max_blocking)
                .thread_name("nodeva-worker")
                .enable_all()
                .build()
                .expect("tokio runtime");
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::bind(&bind).await {
                    Ok(l) => l,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("bind {bind}: {e}")));
                        return;
                    }
                };
                // TLS listener binds before ready is signalled: a TLS
                // port clash fails the whole start, never a silent
                // HTTP-only fallback the user didn't ask for.
                let tls_listener = match &tls_setup {
                    Some(_) => match tokio::net::TcpListener::bind(&tls_bind).await {
                        Ok(l) => Some(l),
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("bind tls {tls_bind}: {e}")));
                            return;
                        }
                    },
                    None => None,
                };
                let _ = ready_tx.send(Ok(()));
                state_for_thread.log(
                    "info",
                    "engine",
                    format!(
                        "NODEVA listening on {bind} (lan={}, read_only={})",
                        state_for_thread.config.lan_enabled, state_for_thread.config.read_only
                    ),
                );
                if let Some(setup) = &tls_setup {
                    state_for_thread.log(
                        "info",
                        "engine",
                        format!(
                            "NODEVA HTTPS listening on {tls_bind} (self-signed, sha256 {})",
                            setup.runtime.fingerprint_sha256
                        ),
                    );
                    if state_for_thread.config.lan_enabled {
                        state_for_thread.log(
                            "warn",
                            "engine",
                            "LAN HTTP is cleartext; prefer HTTPS for credentials and files",
                        );
                    }
                }
                // Phase 4 in-engine scheduler: tick while the server
                // lives (60s; 300s in Lite); only starts due pairs
                // when the cloud service is running. Thermal >= 3
                // skips the tick (delayed, never cancelled). Weak ref
                // so stop ends it.
                {
                    let weak = std::sync::Arc::downgrade(&state_for_thread);
                    tokio::spawn(async move {
                        loop {
                            tokio::time::sleep(std::time::Duration::from_secs(tick_secs)).await;
                            let Some(state) = weak.upgrade() else { break };
                            if perf::scheduler_delayed(perf::thermal_level()) {
                                continue;
                            }
                            let running = state.services.is_running("cloud");
                            state.cloud.scheduler_tick(running, crate::cloud::now_unix());
                        }
                    });
                }
                // Phase 5 diagnostics summary log (opt-in via
                // perf.diagnostics_interval_secs; 0 = no wakeups).
                if diagnostics_interval > 0 {
                    let weak = std::sync::Arc::downgrade(&state_for_thread);
                    tokio::spawn(async move {
                        loop {
                            tokio::time::sleep(std::time::Duration::from_secs(
                                diagnostics_interval,
                            ))
                            .await;
                            let Some(state) = weak.upgrade() else { break };
                            let d = state.diagnostics_json();
                            state.log(
                                "info",
                                "diagnostics",
                                format!(
                                    "uptime={}s transfers={} sync_queue={} threads={} fds={} rss={} thermal={}",
                                    d["uptime_secs"],
                                    d["active_transfers"],
                                    d["sync_queue"],
                                    d["thread_count"],
                                    d["open_fds"],
                                    d["rss_bytes"],
                                    d["thermal_level"],
                                ),
                            );
                        }
                    });
                }
                serve_listeners(
                    state_for_thread.clone(),
                    listener,
                    tls_listener.zip(tls_setup.map(|s| s.acceptor)),
                    rx,
                )
                .await;
                state_for_thread.log("info", "engine", "NODEVA stopped");
            });
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err("server start timed out".into()),
    }
    *guard = Some(RunningServer { state, shutdown: Some(tx), thread: Some(thread) });
    // Phase 5 stability test found this: status_json() re-locks
    // SERVER, so the guard must be dropped first — otherwise
    // start_server (and Android nativeStart) deadlocks forever
    // while the server itself runs fine.
    drop(guard);
    Ok(status_json())
}

/// Phase 6 manual accept loop (replaces `axum::serve`, which exposes
/// no header-read timeout, no timer, and no accept-time connection
/// bound — pre-header slowloris sockets were unbounded because the
/// concurrency middleware only runs after headers are parsed).
///
/// Bounds enforced here:
/// - at most `max_connections` live sockets (HTTP + TLS combined);
///   excess connections are closed at accept time;
/// - hyper http1 header-read timeout 15 s (with TokioTimer), max 64
///   headers, 64 KiB header buffer;
/// - TLS handshake timeout 10 s;
/// - graceful shutdown: stop accepting, hyper graceful-shutdown per
///   connection, hard-abort stragglers after 5 s.
async fn serve_listeners(
    state: state::SharedState,
    http_listener: tokio::net::TcpListener,
    tls: Option<(tokio::net::TcpListener, tokio_rustls::TlsAcceptor)>,
    shutdown_rx: oneshot::Receiver<()>,
) {
    use std::sync::Arc;
    let (shutdown_tx, shutdown_watch) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let _ = shutdown_rx.await;
        let _ = shutdown_tx.send(true);
    });
    let semaphore = Arc::new(tokio::sync::Semaphore::new(state.config.max_connections));
    let http_app = api::build_router_with_transport(state.clone(), false);
    let https_app = api::build_router_with_transport(state.clone(), true);
    let (tls_listener, tls_acceptor) = match tls {
        Some((l, a)) => (Some(l), Some(a)),
        None => (None, None),
    };
    let mut conns = tokio::task::JoinSet::new();
    let mut shutdown_rx = shutdown_watch.clone();
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            accepted = http_listener.accept() => {
                match accepted {
                    Ok((stream, addr)) => {
                        spawn_conn(&mut conns, &semaphore, stream, addr,
                                   http_app.clone(), None, shutdown_watch.clone());
                    }
                    Err(e) => {
                        state.log("warn", "engine", format!("accept error: {e}"));
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
            }
            accepted = async {
                match &tls_listener {
                    Some(l) => l.accept().await.map(Some),
                    None => std::future::pending().await,
                }
            } => {
                match accepted {
                    Ok(Some((stream, addr))) => {
                        spawn_conn(&mut conns, &semaphore, stream, addr,
                                   https_app.clone(), tls_acceptor.clone(),
                                   shutdown_watch.clone());
                    }
                    Ok(None) => {}
                    Err(e) => {
                        state.log("warn", "engine", format!("tls accept error: {e}"));
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
            }
            _ = shutdown_rx.changed() => break,
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
    // Graceful drain, bounded.
    let drain = async {
        while conns.join_next().await.is_some() {}
    };
    if tokio::time::timeout(std::time::Duration::from_secs(5), drain)
        .await
        .is_err()
    {
        conns.abort_all();
        while conns.join_next().await.is_some() {}
    }
}

fn spawn_conn(
    conns: &mut tokio::task::JoinSet<()>,
    semaphore: &std::sync::Arc<tokio::sync::Semaphore>,
    stream: tokio::net::TcpStream,
    addr: std::net::SocketAddr,
    app: axum::Router,
    tls_acceptor: Option<tokio_rustls::TlsAcceptor>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let permit = match semaphore.clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => {
            // At the connection bound: close immediately rather than
            // queueing unbounded pre-header sockets.
            drop(stream);
            return;
        }
    };
    let _ = stream.set_nodelay(true);
    conns.spawn(async move {
        let _permit = permit;
        match tls_acceptor {
            Some(acceptor) => {
                let handshake = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    acceptor.accept(stream),
                )
                .await;
                if let Ok(Ok(tls_stream)) = handshake {
                    serve_conn(tls_stream, addr, app, shutdown).await;
                }
                // Failed/timed-out handshakes just close.
            }
            None => serve_conn(stream, addr, app, shutdown).await,
        }
    });
}

async fn serve_conn<IO>(
    io: IO,
    addr: std::net::SocketAddr,
    app: axum::Router,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use tower_service::Service as _;
    let mut make = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    let svc = match make.call(addr).await {
        Ok(s) => s,
        Err(_) => return,
    };
    let hyper_service = hyper_util::service::TowerToHyperService::new(svc);
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(std::time::Duration::from_secs(15))
        .max_headers(64)
        // 256 KiB, not 64: hyper's buffer cap also bounds write
        // coalescing, and 64 KiB measurably cut loopback download
        // throughput (~1750 vs ~2300 MiB/s in the Phase 6 bench).
        .max_buf_size(256 * 1024);
    let conn = builder.serve_connection(hyper_util::rt::TokioIo::new(io), hyper_service);
    let mut conn = std::pin::pin!(conn);
    // Not `wait_for`: its Ref guard is !Send across the drain await.
    let shutdown_fut = async {
        loop {
            if *shutdown.borrow() {
                break;
            }
            if shutdown.changed().await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = conn.as_mut() => {}
        _ = shutdown_fut => {
            conn.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), conn.as_mut()).await;
        }
    }
}

pub fn stop_server() -> Result<String, String> {
    let mut guard = SERVER.lock().map_err(|_| "server lock poisoned")?;
    if let Some(mut server) = guard.take() {
        if let Some(tx) = server.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = server.thread.take() {
            let _ = thread.join();
        }
        Ok(serde_json::json!({ "running": false }).to_string())
    } else {
        Ok(serde_json::json!({ "running": false, "note": "was not running" }).to_string())
    }
}

pub fn status_json() -> String {
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => return serde_json::json!({ "running": false, "error": "lock" }).to_string(),
    };
    match guard.as_ref() {
        Some(server) => {
            let s = &server.state;
            let sites = s.websites_snapshot();
            serde_json::json!({
                "running": true,
                "version": env!("CARGO_PKG_VERSION"),
                "uptime_secs": s.uptime_secs(),
                "port": s.config.port,
                "lan_enabled": s.config.lan_enabled,
                "tls": s.tls_status_json(),
                "read_only": s.config.read_only,
                "active_sessions": s.active_sessions(),
                "active_requests": s.active_requests.load(std::sync::atomic::Ordering::Relaxed),
                "total_requests": s.total_requests.load(std::sync::atomic::Ordering::Relaxed),
                "root_dir": s.config.root_dir.to_string_lossy(),
                "roots": s.config.effective_roots().iter().map(|r| serde_json::json!({
                    "id": r.id, "name": r.name, "kind": r.kind.as_str(),
                    "read_only": r.effective_read_only(s.config.read_only),
                })).collect::<Vec<_>>(),
                "active_transfers": s.transfers.active_count(),
                "max_concurrent_transfers": s.config.max_concurrent_transfers,
                // Phase 3: same service snapshots as GET /api/v1/services.
                "services": s.services.list(),
                "sites": {
                    "count": sites.len(),
                    "enabled": sites.iter().filter(|x| x.enabled).count(),
                    "public": sites.iter().filter(|x| x.public).count(),
                },
                // Phase 5: same payload as GET /api/v1/diagnostics.
                "diagnostics": s.diagnostics_json(),
                "media": {
                    "roots": s.config.effective_media_roots().len(),
                    "thumbnails_enabled": s.config.media.thumbnails_enabled,
                },
                "cloud": s.cloud.status_json(s.services.is_running("cloud")),
            })
            .to_string()
        }
        None => serde_json::json!({
            "running": false,
            "diagnostics": stopped_diagnostics(),
        })
        .to_string(),
    }
}

/// Diagnostics shape when the engine is stopped: same fields, zeroed
/// counters, measured process stats still real (the app process is
/// alive even when the server is not).
fn stopped_diagnostics() -> serde_json::Value {
    let proc = perf::proc_stats();
    serde_json::json!({
        "uptime_secs": 0,
        "engine_state": "stopped",
        "active_connections": 0,
        "active_transfers": 0,
        "active_services": [],
        "thread_count": proc.thread_count,
        "open_fds": proc.open_fds,
        "rss_bytes": proc.rss_bytes,
        "cache": { "thumbnail_items": 0, "thumbnail_bytes": 0, "thumbnail_max_bytes": 0 },
        "sync_queue": 0,
        "thermal_level": perf::thermal_level(),
        "lite_mode": false,
        "effective": {
            "worker_threads": 0,
            "transfer_buffer_bytes": perf::DEFAULT_TRANSFER_BUFFER_BYTES,
            "max_concurrent_transfers": 0,
        },
        "measured_vs_estimate": "thread_count/open_fds/rss_bytes measured from /proc/self (null when unavailable); engine stopped so counters are zero",
        "version": env!("CARGO_PKG_VERSION"),
    })
}

/// Phase 5 thermal push from Android (`PowerManager` thermal status
/// via JNI `nativeSetThermalLevel`). Stored process-globally, so a
/// level pushed while stopped applies at next start. Policy:
/// level >= 2 halves effective concurrent transfers (ceil, min 1),
/// level >= 3 delays sync-scheduler ticks and disables thumbnails
/// effectively. Never shuts the server down.
pub fn set_thermal_level_json(level: i32) -> String {
    let stored = perf::set_thermal_level(level);
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => {
            return serde_json::json!({
                "error": { "code": "internal", "message": "server lock" }
            })
            .to_string()
        }
    };
    match guard.as_ref() {
        Some(server) => {
            server.state.apply_thermal_level(stored);
            let d = server.state.diagnostics_json();
            serde_json::json!({
                "ok": true,
                "running": true,
                "thermal_level": stored,
                "effective": d["effective"],
                "thumbnails_effective_enabled": d["thumbnails_effective_enabled"],
                "sync_scheduler_delayed": d["sync_scheduler_delayed"],
            })
            .to_string()
        }
        None => serde_json::json!({
            "ok": true,
            "running": false,
            "thermal_level": stored,
            "note": "stored; applies at next engine start",
        })
        .to_string(),
    }
}

pub fn logs_json() -> String {
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => return "{\"logs\":[]}".to_string(),
    };
    match guard.as_ref() {
        Some(server) => {
            #[derive(serde::Serialize)]
            struct Logs<'a> {
                logs: &'a std::collections::VecDeque<state::LogEntry>,
            }
            match server.state.logs.lock() {
                Ok(entries) => serde_json::to_string(&Logs { logs: &entries })
                    .unwrap_or_else(|_| "{\"logs\":[]}".to_string()),
                Err(_) => "{\"logs\":[]}".to_string(),
            }
        }
        None => "{\"logs\":[]}".to_string(),
    }
}

/// Same payload as `GET /api/v1/transfers` (for the Android UI via JNI).
pub fn transfers_json() -> String {
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => return "{\"transfers\":[]}".to_string(),
    };
    match guard.as_ref() {
        Some(server) => {
            serde_json::json!({ "transfers": server.state.transfers.list() }).to_string()
        }
        None => "{\"transfers\":[]}".to_string(),
    }
}

/// Cancel one transfer (for the Android UI via JNI).
pub fn cancel_transfer_json(id: &str) -> String {
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => {
            return serde_json::json!({"error":{"code":"internal","message":"server lock"}})
                .to_string()
        }
    };
    match guard.as_ref() {
        Some(server) => match server.state.transfers.cancel(id) {
            Some(info) => serde_json::json!({ "ok": true, "transfer": info }).to_string(),
            None => serde_json::json!({
                "error": { "code": "not_found", "message": "transfer not found" }
            })
            .to_string(),
        },
        None => serde_json::json!({
            "error": { "code": "not_found", "message": "server not running" }
        })
        .to_string(),
    }
}

/// Same payload as `GET /api/v1/services` (for the Android UI via JNI):
/// `{"services":[{id,name,description,enabled,status,health,
/// active_connections,error,config,resources}, ...]}`. When the server
/// is not running, `services` is empty and `running` is false.
pub fn services_json() -> String {
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => return "{\"services\":[],\"running\":false}".to_string(),
    };
    match guard.as_ref() {
        Some(server) => {
            serde_json::json!({ "services": server.state.services.list(), "running": true })
                .to_string()
        }
        None => "{\"services\":[],\"running\":false}".to_string(),
    }
}

/// Start/stop one service by id (for the Android UI via JNI).
/// `action` is "start" or "stop". Returns `{ok:true, service:{...}}`
/// or the standard `{error:{code,message}}` envelope. Identical
/// semantics to `POST /api/v1/services/{id}/start|stop`.
pub fn service_action_json(id: &str, action: &str) -> String {
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => {
            return serde_json::json!({"error":{"code":"internal","message":"server lock"}})
                .to_string()
        }
    };
    match guard.as_ref() {
        Some(server) => {
            if !server.state.services.is_known(id) {
                return serde_json::json!({
                    "error": { "code": "not_found", "message": "unknown service" }
                })
                .to_string();
            }
            match server.state.service_action(id, action) {
                Ok(service) => serde_json::json!({ "ok": true, "service": service }).to_string(),
                Err(e) => serde_json::json!({
                    "error": { "code": "service_error", "message": e }
                })
                .to_string(),
            }
        }
        None => serde_json::json!({
            "error": { "code": "not_found", "message": "server not running" }
        })
        .to_string(),
    }
}

fn cleanup_stale_parts(dir: &std::path::Path, depth: usize) {
    if depth > 16 { return; }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            cleanup_stale_parts(&path, depth + 1);
        } else if ft.is_file()
            && path.file_name().map(|n| { let n = n.to_string_lossy(); n.ends_with(".part") || n.ends_with(".nodeva-part") }).unwrap_or(false)
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Personal Cloud for the Android UI via JNI (Phase 4). Mirrors the
/// `/api/v1/cloud/*` + `/api/v1/sync/*` payloads exactly (same manager,
/// same shapes — see docs/SYNC-PROTOCOL.md); the difference is only the
/// transport: the owner-local app has no HTTP session/password, exactly
/// like `nativeServices`/`nativeServiceAction` in Phase 3. Reads and
/// pair CRUD work whenever the engine runs so the owner can inspect /
/// configure pairs while the `cloud` service is stopped; starting a
/// sync or resolving a conflict requires the service to be running,
/// same as HTTP (503 `service_stopped` there, error envelope here).
/// `action`: status|pairs|create_pair|patch_pair|delete_pair|start|
/// cancel|conflicts|resolve|history|pause|resume|manifest.
/// `payload_json` carries ids/fields per action (see CloudUi callers).
pub fn cloud_json(action: &str, payload_json: &str) -> String {
    use cloud::manager::SyncOptions;
    let err = |code: &str, msg: String| {
        serde_json::json!({ "error": { "code": code, "message": msg } }).to_string()
    };
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => return err("internal", "server lock".into()),
    };
    let Some(server) = guard.as_ref() else {
        return err("not_found", "server not running".into());
    };
    // Clone the Arc and drop the SERVER lock before doing work:
    // a synchronous dry-run scan must not block status/stop/thermal
    // for its whole duration (Phase 5 lock audit).
    let state = server.state.clone();
    drop(guard);
    let cloud = &state.cloud;
    let payload: serde_json::Value =
        serde_json::from_str(payload_json).unwrap_or(serde_json::json!({}));
    let id = payload.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let cloud_running = state.services.is_running("cloud");
    match action {
        "status" => cloud.status_json(cloud_running).to_string(),
        "pairs" => serde_json::json!({ "pairs": cloud.pairs() }).to_string(),
        "conflicts" => serde_json::json!({ "conflicts": cloud.conflicts() }).to_string(),
        "history" => serde_json::json!({ "history": cloud.history() }).to_string(),
        "pause" => match cloud.pause_all() {
            Ok(()) => serde_json::json!({ "ok": true, "paused": true }).to_string(),
            Err(e) => err(&e.code, e.message),
        },
        "resume" => match cloud.resume() {
            Ok(()) => serde_json::json!({ "ok": true, "paused": false }).to_string(),
            Err(e) => err(&e.code, e.message),
        },
        "create_pair" => {
            match serde_json::from_value::<cloud::SyncPair>(payload.clone()) {
                Ok(pair) => match cloud.create_pair(pair) {
                    Ok(created) => serde_json::json!({ "pair": created }).to_string(),
                    Err(e) => err(&e.code, e.message),
                },
                Err(e) => err("invalid_pair", format!("invalid pair fields: {e}")),
            }
        }
        "patch_pair" => {
            let Some(current) = cloud.pair(&id) else {
                return err("not_found", "sync pair not found".into());
            };
            let mut merged = serde_json::to_value(&current).unwrap();
            if let (serde_json::Value::Object(base), serde_json::Value::Object(patch)) =
                (&mut merged, payload.clone())
            {
                for (k, v) in patch {
                    if k != "id" && k != "last_sync_at" && k != "last_status" {
                        base.insert(k, v);
                    }
                }
            }
            match serde_json::from_value::<cloud::SyncPair>(merged) {
                Ok(updated) => match cloud.replace_pair(updated) {
                    Ok(pair) => serde_json::json!({ "pair": pair }).to_string(),
                    Err(e) => err(&e.code, e.message),
                },
                Err(e) => err("invalid_pair", format!("invalid pair fields: {e}")),
            }
        }
        "delete_pair" => match cloud.delete_pair(&id) {
            Ok(()) => serde_json::json!({ "ok": true }).to_string(),
            Err(e) => err(&e.code, e.message),
        },
        "cancel" => {
            if cloud.pair(&id).is_none() {
                return err("not_found", "sync pair not found".into());
            }
            serde_json::json!({ "ok": true, "cancelled": cloud.cancel_pair(&id) }).to_string()
        }
        "manifest" => {
            let offset = payload.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let limit = payload.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
            match cloud.manifest_page(&id, offset, limit) {
                Ok((entries, total)) => serde_json::json!({
                    "entries": entries, "total": total, "offset": offset, "limit": limit
                })
                .to_string(),
                Err(e) => err(&e.code, e.message),
            }
        }
        "start" => {
            if !cloud_running {
                return err("service_stopped", "cloud service is stopped".into());
            }
            let dry_run = payload.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
            if dry_run {
                // Synchronous scan; the Android caller runs this on a
                // background thread, like the HTTP spawn_blocking path.
                return match cloud.dry_run(&id) {
                    Ok(plan) => serde_json::json!({
                        "dry_run": true, "pair_id": id, "plan": plan
                    })
                    .to_string(),
                    Err(e) => err(&e.code, e.message),
                };
            }
            let confirm = payload
                .get("confirm_deletions")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match cloud.begin_run(&id) {
                Ok(run) => {
                    let snapshot = run.state.lock().map(|s| s.clone()).ok();
                    let manager = cloud.clone();
                    std::thread::spawn(move || {
                        manager.execute_run(
                            run,
                            SyncOptions { confirm_deletions: confirm, ..Default::default() },
                        );
                    });
                    serde_json::json!({ "ok": true, "run": snapshot }).to_string()
                }
                Err(e) => err(&e.code, e.message),
            }
        }
        "resolve" => {
            if !cloud_running {
                return err("service_stopped", "cloud service is stopped".into());
            }
            let resolution = payload
                .get("resolution")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            match cloud.resolve_conflict(&id, &resolution) {
                Ok(conflict) => serde_json::json!({
                    "ok": true, "resolved": conflict, "resolution": resolution
                })
                .to_string(),
                Err(e) => err(&e.code, e.message),
            }
        }
        _ => err("bad_request", format!("unknown cloud action {action:?}")),
    }
}

/// Live network-state update from Android (ConnectivityManager):
/// `wifi|unmetered|metered|offline|unknown`. No-op envelope when the
/// server is stopped — the next start config carries the fresh value.
pub fn set_network_state_json(state_name: &str) -> String {
    let guard = match SERVER.lock() {
        Ok(g) => g,
        Err(_) => {
            return serde_json::json!({"error":{"code":"internal","message":"server lock"}})
                .to_string()
        }
    };
    match guard.as_ref() {
        Some(server) => match server.state.cloud.set_network_state(state_name) {
            Ok(v) => serde_json::json!({ "ok": true, "network_state": v }).to_string(),
            Err(e) => {
                serde_json::json!({ "error": { "code": e.code, "message": e.message } })
                    .to_string()
            }
        },
        None => serde_json::json!({ "ok": false, "note": "server not running" }).to_string(),
    }
}
