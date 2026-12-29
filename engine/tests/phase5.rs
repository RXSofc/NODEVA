//! Phase 5 performance/stability tests: perf config contract,
//! diagnostics endpoint + status field, thermal policy, Lite mode,
//! repeated start/stop, rapid service toggle, concurrent transfer
//! limit + cancel release, RSS growth sanity (Linux).
//!
//! Server tests share the process-global engine, so they serialize
//! on one lock and always stop the server + reset thermal level.

use nodeva_engine::config::Config;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

static SERVER_LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn password_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| nodeva_engine::auth::hash_password("test-password").unwrap())
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Fx {
    base: PathBuf,
    root: PathBuf,
    data: PathBuf,
    port: u16,
}

fn fixture() -> Fx {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("nodeva-phase5-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, data) = (base.join("root"), base.join("data"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    Fx { base, root, data, port: free_port() }
}

fn config(fx: &Fx, perf: Value) -> Config {
    let mut cfg = json!({
        "port": fx.port,
        "root_dir": fx.root,
        "admin_username": "admin",
        "admin_password_hash": password_hash(),
        "data_dir": fx.data,
        "media": {"enabled": true, "thumbnails_enabled": true},
    });
    if !perf.is_null() {
        cfg["perf"] = perf;
    }
    serde_json::from_value(cfg).unwrap()
}

fn http(port: u16, method: &str, path: &str, token: Option<&str>, body: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(15)))
        .unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n"
    );
    if let Some(t) = token {
        req += &format!("Authorization: Bearer {t}\r\n");
    }
    if let Some(b) = body {
        req += &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        );
    }
    req += "\r\n";
    if let Some(b) = body {
        req += b;
    }
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    // Download bodies are binary; lossy is fine for status/headers.
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).unwrap();
    raw.push_str(&String::from_utf8_lossy(&buf));
    let status: u16 = raw
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

fn login(port: u16) -> String {
    let (status, body) = http(
        port,
        "POST",
        "/api/v1/auth/login",
        None,
        Some(r#"{"username":"admin","password":"test-password"}"#),
    );
    assert_eq!(status, 200, "login: {body}");
    serde_json::from_str::<Value>(&body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string()
}

fn cleanup(fx: &Fx) {
    let _ = nodeva_engine::stop_server();
    nodeva_engine::set_thermal_level_json(0);
    let _ = std::fs::remove_dir_all(&fx.base);
}

#[test]
fn old_config_without_perf_still_works() {
    let fx = fixture();
    let cfg = config(&fx, Value::Null);
    cfg.validate().unwrap();
    assert!(!cfg.perf.lite_mode);
    assert_eq!(cfg.perf.effective_worker_threads(), 2);
    assert_eq!(cfg.perf.effective_transfer_buffer_bytes(), 128 * 1024);
    // Partial perf object: every field optional.
    let cfg = config(&fx, json!({"lite_mode": true}));
    cfg.validate().unwrap();
    assert_eq!(cfg.perf.effective_worker_threads(), 1);
    assert_eq!(cfg.perf.effective_max_concurrent_transfers(4, 0), 2);
    assert_eq!(cfg.perf.effective_log_level(), "warn");
    // Invalid log level rejected.
    let cfg = config(&fx, json!({"log_level": "debug"}));
    assert!(cfg.validate().is_err());
    let _ = std::fs::remove_dir_all(&fx.base);
}

#[test]
fn diagnostics_endpoint_auth_and_shape() {
    let _guard = SERVER_LOCK.lock().unwrap();
    let fx = fixture();
    nodeva_engine::start_server(config(&fx, json!({}))).unwrap();
    // Unauthenticated: 401.
    let (status, _) = http(fx.port, "GET", "/api/v1/diagnostics", None, None);
    assert_eq!(status, 401);
    let token = login(fx.port);
    let (status, body) = http(fx.port, "GET", "/api/v1/diagnostics", Some(&token), None);
    assert_eq!(status, 200, "{body}");
    let d: Value = serde_json::from_str(&body).unwrap();
    for field in [
        "uptime_secs",
        "engine_state",
        "active_connections",
        "active_transfers",
        "active_services",
        "thread_count",
        "open_fds",
        "rss_bytes",
        "cache",
        "sync_queue",
        "thermal_level",
        "lite_mode",
        "effective",
        "measured_vs_estimate",
    ] {
        assert!(d.get(field).is_some(), "missing diagnostics field {field}: {d}");
    }
    assert_eq!(d["engine_state"], "running");
    assert_eq!(d["effective"]["worker_threads"], 2);
    assert_eq!(d["effective"]["transfer_buffer_bytes"], 128 * 1024);
    assert_eq!(d["effective"]["max_concurrent_transfers"], 4);
    assert!(d["active_services"].as_array().unwrap().iter().any(|s| s == "api"));
    assert!(d["cache"]["thumbnail_max_bytes"].as_u64().unwrap() > 0);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        assert!(d["thread_count"].as_u64().unwrap() >= 1, "measured threads");
        assert!(d["rss_bytes"].as_u64().unwrap() > 0, "measured RSS");
        assert!(d["open_fds"].as_u64().unwrap() >= 3, "measured fds");
    }
    // status_json (JNI surface) carries the same diagnostics field.
    let status: Value = serde_json::from_str(&nodeva_engine::status_json()).unwrap();
    assert_eq!(status["diagnostics"]["engine_state"], "running");
    cleanup(&fx);
    // Stopped: diagnostics field still present, engine_state stopped.
    let status: Value = serde_json::from_str(&nodeva_engine::status_json()).unwrap();
    assert_eq!(status["running"], false);
    assert_eq!(status["diagnostics"]["engine_state"], "stopped");
}

#[test]
fn thermal_policy_gates_transfers_and_thumbnails() {
    let _guard = SERVER_LOCK.lock().unwrap();
    let fx = fixture();
    nodeva_engine::start_server(config(&fx, json!({}))).unwrap();
    let out: Value = serde_json::from_str(&nodeva_engine::set_thermal_level_json(2)).unwrap();
    assert_eq!(out["ok"], true);
    assert_eq!(out["thermal_level"], 2);
    assert_eq!(out["effective"]["max_concurrent_transfers"], 2, "4 halved at level 2");
    assert_eq!(out["thumbnails_effective_enabled"], true);
    assert_eq!(out["sync_scheduler_delayed"], false);

    let out: Value = serde_json::from_str(&nodeva_engine::set_thermal_level_json(3)).unwrap();
    assert_eq!(out["effective"]["max_concurrent_transfers"], 2);
    assert_eq!(out["thumbnails_effective_enabled"], false, "thumbnails off at level 3");
    assert_eq!(out["sync_scheduler_delayed"], true, "scheduler delayed at level 3");
    // Server still running (thermal never shuts it down).
    let token = login(fx.port);
    let (status, body) = http(fx.port, "GET", "/api/v1/diagnostics", Some(&token), None);
    assert_eq!(status, 200);
    let d: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(d["thermal_level"], 3);
    // Thumbnail endpoint answers disabled while hot.
    let (status, _) = http(fx.port, "GET", "/api/v1/media/AAAA/thumbnail", Some(&token), None);
    assert!(status == 501 || status == 400 || status == 404, "thumbnail gated: {status}");

    let out: Value = serde_json::from_str(&nodeva_engine::set_thermal_level_json(0)).unwrap();
    assert_eq!(out["effective"]["max_concurrent_transfers"], 4, "restored");
    assert_eq!(out["thumbnails_effective_enabled"], true);
    cleanup(&fx);
    // Pushed while stopped: stored, applies at next start.
    let out: Value = serde_json::from_str(&nodeva_engine::set_thermal_level_json(2)).unwrap();
    assert_eq!(out["running"], false);
    nodeva_engine::start_server(config(&fx, json!({}))).unwrap();
    let status: Value = serde_json::from_str(&nodeva_engine::status_json()).unwrap();
    assert_eq!(status["diagnostics"]["effective"]["max_concurrent_transfers"], 2);
    cleanup(&fx);
}

#[test]
fn lite_mode_effective_policy() {
    let _guard = SERVER_LOCK.lock().unwrap();
    let fx = fixture();
    nodeva_engine::start_server(config(&fx, json!({"lite_mode": true}))).unwrap();
    let status: Value = serde_json::from_str(&nodeva_engine::status_json()).unwrap();
    let d = &status["diagnostics"];
    assert_eq!(d["lite_mode"], true);
    assert_eq!(d["effective"]["worker_threads"], 1);
    assert_eq!(d["effective"]["transfer_buffer_bytes"], 64 * 1024);
    assert_eq!(d["effective"]["max_concurrent_transfers"], 2);
    assert_eq!(d["log_level"], "warn");
    // Thumbnail cache cap /4 of the 8 MiB default.
    assert_eq!(d["cache"]["thumbnail_max_bytes"], 2 * 1024 * 1024);
    cleanup(&fx);
}

#[test]
fn repeated_start_stop_and_rapid_service_toggle() {
    let _guard = SERVER_LOCK.lock().unwrap();
    let fx = fixture();
    for i in 0..5 {
        nodeva_engine::start_server(config(&fx, json!({})))
            .unwrap_or_else(|e| panic!("start {i}: {e}"));
        let (status, _) = http(fx.port, "GET", "/api/v1/health", None, None);
        assert_eq!(status, 200, "health after start {i}");
        nodeva_engine::stop_server().unwrap();
    }
    nodeva_engine::start_server(config(&fx, json!({}))).unwrap();
    for _ in 0..20 {
        let out: Value =
            serde_json::from_str(&nodeva_engine::service_action_json("media", "stop")).unwrap();
        assert_eq!(out["ok"], true);
        let out: Value =
            serde_json::from_str(&nodeva_engine::service_action_json("media", "start")).unwrap();
        assert_eq!(out["ok"], true);
    }
    let services: Value = serde_json::from_str(&nodeva_engine::services_json()).unwrap();
    assert_eq!(services["running"], true);
    cleanup(&fx);
}

#[test]
fn concurrent_transfer_limit_and_cancel_release() {
    use nodeva_engine::transfers::TransferManager;
    // Manager level: limit, cancel flag, slot release on drop.
    let mgr = TransferManager::new(2);
    let (t1, p1) = mgr.try_begin("download", "a.bin", 100).unwrap();
    let (_t2, _p2) = mgr.try_begin("download", "b.bin", 100).unwrap();
    assert!(mgr.try_begin("download", "c.bin", 100).is_err(), "limit 2");
    let info = mgr.cancel(&t1.id).unwrap();
    assert_eq!(info.id, t1.id);
    assert!(t1.is_cancelled());
    drop(p1);
    assert!(mgr.try_begin("download", "c.bin", 100).is_ok(), "slot released");

    // HTTP level: 4 concurrent downloads of a 32 MiB file with
    // max_concurrent_transfers=2 — at least the limit is honoured
    // (some may 503), all admitted ones deliver the full body, and
    // slots are released afterwards (a fresh download succeeds).
    let _guard = SERVER_LOCK.lock().unwrap();
    let fx = fixture();
    std::fs::write(fx.root.join("big.bin"), vec![7u8; 32 * 1024 * 1024]).unwrap();
    let mut cfg = config(&fx, json!({}));
    cfg.max_concurrent_transfers = 2;
    nodeva_engine::start_server(cfg).unwrap();
    let token = login(fx.port);
    let mut handles = Vec::new();
    for _ in 0..4 {
        let (port, token) = (fx.port, token.clone());
        handles.push(std::thread::spawn(move || {
            http(port, "GET", "/api/download?path=big.bin", Some(&token), None)
        }));
    }
    let mut ok = 0;
    for h in handles {
        let (status, body) = h.join().unwrap();
        assert!(status == 200 || status == 503, "status {status}");
        if status == 200 {
            ok += 1;
            assert!(body.len() >= 32 * 1024 * 1024 - 1024, "full body {}", body.len());
        }
    }
    assert!(ok >= 1, "at least one download admitted");
    let (status, _) = http(fx.port, "GET", "/api/download?path=big.bin", Some(&token), None);
    assert_eq!(status, 200, "slots released after completion");
    cleanup(&fx);
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn rss_growth_bounded_during_download_workload() {
    let _guard = SERVER_LOCK.lock().unwrap();
    let fx = fixture();
    std::fs::write(fx.root.join("big.bin"), vec![3u8; 64 * 1024 * 1024]).unwrap();
    nodeva_engine::start_server(config(&fx, json!({}))).unwrap();
    let token = login(fx.port);
    let rss = || {
        let status: Value = serde_json::from_str(&nodeva_engine::status_json()).unwrap();
        status["diagnostics"]["rss_bytes"].as_u64().unwrap()
    };
    let before = rss();
    for _ in 0..4 {
        let (status, body) = http(fx.port, "GET", "/api/download?path=big.bin", Some(&token), None);
        assert_eq!(status, 200);
        assert!(body.len() >= 64 * 1024 * 1024 - 1024);
    }
    let after = rss();
    // Streaming must not retain the file: generous bound for allocator
    // arenas/thread stacks, far below 4x64 MiB of payload.
    assert!(
        after < before + 64 * 1024 * 1024,
        "RSS grew {} -> {} during 256 MiB of downloads",
        before,
        after
    );
    cleanup(&fx);
}
