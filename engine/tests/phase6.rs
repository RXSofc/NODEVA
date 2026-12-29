//! Phase 6 tests: security headers/cookie flags, backup export/import
//! (no hash leak, invalid import leaves config untouched, valid
//! import round-trips with restart reporting), TLS listener +
//! fingerprint stability, Phase 5 config compatibility, and the
//! legacy root-delete "." bypass fix.
//!
//! Server tests share the process-global engine, so they serialize
//! on one lock and always stop the server.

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
    let base = std::env::temp_dir().join(format!("nodeva-phase6-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, data) = (base.join("root"), base.join("data"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    Fx { base, root, data, port: free_port() }
}

/// A Phase 5-shaped config: no `tls_*`, no backup fields, perf present.
fn phase5_config(fx: &Fx) -> Config {
    serde_json::from_value(json!({
        "port": fx.port,
        "lan_enabled": false,
        "root_dir": fx.root,
        "admin_username": "admin",
        "admin_password_hash": password_hash(),
        "data_dir": fx.data,
        "perf": {"lite_mode": false, "worker_threads": 0,
                 "transfer_buffer_kib": 0, "diagnostics_interval_secs": 0,
                 "log_level": "info"},
    }))
    .unwrap()
}

/// Raw HTTP returning (status, headers-lowercased, body).
fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(15)))
        .unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    for (k, v) in headers {
        req += &format!("{k}: {v}\r\n");
    }
    if let Some(b) = body {
        req += &format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len());
    }
    req += "\r\n";
    if let Some(b) = body {
        req += b;
    }
    stream.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).unwrap();
    let raw = String::from_utf8_lossy(&buf).to_string();
    let status: u16 = raw
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut parts = raw.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or("").to_ascii_lowercase();
    let mut body = parts.next().unwrap_or("").to_string();
    if head.contains("transfer-encoding: chunked") {
        // Minimal chunked decoder (service-gated routes stream).
        let mut decoded = String::new();
        let mut rest = body.as_str();
        while let Some((size_line, tail)) = rest.split_once("\r\n") {
            let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            decoded.push_str(&tail[..size.min(tail.len())]);
            rest = &tail[size.min(tail.len())..];
            rest = rest.strip_prefix("\r\n").unwrap_or(rest);
        }
        body = decoded;
    }
    (status, head, body)
}

fn login(port: u16) -> (String, String, String) {
    let (status, head, body) = http(
        port,
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(r#"{"username":"admin","password":"test-password"}"#),
    );
    assert_eq!(status, 200, "login: {body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    (
        v["token"].as_str().unwrap().to_string(),
        v["csrf_token"].as_str().unwrap().to_string(),
        head,
    )
}

fn cleanup(fx: &Fx) {
    let _ = nodeva_engine::stop_server();
    let _ = std::fs::remove_dir_all(&fx.base);
}

#[test]
fn phase5_config_without_new_fields_still_works() {
    let _guard = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = nodeva_engine::stop_server(); // in case a prior test panicked
    let fx = fixture();
    let cfg = phase5_config(&fx);
    cfg.validate().unwrap();
    assert!(!cfg.tls_enabled, "TLS defaults off for old configs");
    assert_eq!(cfg.tls_port, 8443, "documented default TLS port");
    nodeva_engine::start_server(cfg).unwrap();
    let (status, _, body) = http(fx.port, "GET", "/api/v1/health", &[], None);
    assert_eq!(status, 200, "{body}");
    let (token, _, _) = login(fx.port);
    let bearer = format!("Bearer {token}");
    let (status, _, body) = http(
        fx.port,
        "GET",
        "/api/v1/status",
        &[("Authorization", &bearer)],
        None,
    );
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["tls"]["enabled"], false);
    assert_eq!(v["tls"]["port"], 8443);
    assert!(v["version"].as_str().unwrap().starts_with("1.0.0"));
    cleanup(&fx);
}

#[test]
fn security_headers_cookie_flags_and_no_cors() {
    let _guard = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = nodeva_engine::stop_server(); // in case a prior test panicked
    let fx = fixture();
    nodeva_engine::start_server(phase5_config(&fx)).unwrap();

    // Dashboard: strict admin header set.
    let (status, head, _) = http(fx.port, "GET", "/", &[], None);
    assert_eq!(status, 200);
    for expected in [
        "x-content-type-options: nosniff",
        "x-frame-options: deny",
        "referrer-policy: no-referrer",
        "content-security-policy:",
        "frame-ancestors 'none'",
    ] {
        assert!(head.contains(expected), "dashboard missing {expected}: {head}");
    }
    assert!(!head.contains("access-control-allow-origin"), "no permissive CORS");

    // Login: cookie flags + no-store; no Secure on plain HTTP.
    let (token, _csrf, head) = login(fx.port);
    assert!(head.contains("httponly"), "cookie HttpOnly: {head}");
    assert!(head.contains("samesite=strict"), "cookie SameSite: {head}");
    assert!(!head.contains("; secure"), "no Secure flag over HTTP: {head}");
    assert!(head.contains("cache-control: no-store"), "auth no-store: {head}");

    // API JSON: no-store default.
    let bearer = format!("Bearer {token}");
    let (status, head, _) = http(
        fx.port,
        "GET",
        "/api/v1/status",
        &[("Authorization", &bearer)],
        None,
    );
    assert_eq!(status, 200);
    assert!(head.contains("cache-control: no-store"), "api no-store: {head}");
    assert!(head.contains("x-content-type-options: nosniff"));

    // Wrong method -> 405 (not silently handled), still no CORS.
    let (status, head, _) = http(fx.port, "OPTIONS", "/api/v1/status", &[], None);
    assert!(status == 401 || status == 405, "OPTIONS preflight not granted: {head}");
    assert!(!head.contains("access-control-allow-origin"));

    // Internal-error shape stays generic (404 fallback here).
    let (status, _, body) = http(fx.port, "GET", "/api/v1/nope", &[], None);
    assert_eq!(status, 404);
    assert!(body.contains("not_found"), "{body}");
    cleanup(&fx);
}

#[test]
fn backup_export_no_hash_import_invalid_unchanged_valid_roundtrip() {
    let _guard = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = nodeva_engine::stop_server(); // in case a prior test panicked
    let fx = fixture();
    std::fs::create_dir_all(fx.root.join("site")).unwrap();
    std::fs::write(fx.root.join("site/index.html"), "<h1>hi</h1>").unwrap();
    nodeva_engine::start_server(phase5_config(&fx)).unwrap();
    let (token, csrf, _) = login(fx.port);
    let bearer = format!("Bearer {token}");
    let auth: [(&str, &str); 1] = [("Authorization", &bearer)];

    // Unauthenticated export refused.
    let (status, _, _) = http(fx.port, "GET", "/api/v1/backup/export", &[], None);
    assert_eq!(status, 401);

    let (status, _, body) = http(fx.port, "GET", "/api/v1/backup/export", &auth, None);
    assert_eq!(status, 200, "{body}");
    assert!(!body.contains("admin_password_hash"), "export strips hash key: {body}");
    assert!(!body.contains("$argon2id$"), "export contains no hash value");
    assert!(!body.contains(password_hash()), "export contains no hash value");
    let export: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(export["format"], "nodeva-backup");
    assert_eq!(export["version"], 1);
    assert!(export["exported_at"].as_i64().unwrap() > 0);
    assert!(export["service_states"].as_array().unwrap().len() >= 6);

    // Invalid imports: wrong format, bad version, semantically
    // invalid config (privileged port), duplicate slug. None may
    // change the live config.
    let mut bad = export.clone();
    bad["format"] = json!("something-else");
    let (status, _, _) = http(
        fx.port, "POST", "/api/v1/backup/import", &auth, Some(&bad.to_string()),
    );
    assert_eq!(status, 400, "wrong format rejected");

    let mut bad = export.clone();
    bad["config"]["port"] = json!(80);
    let (status, _, body) = http(
        fx.port, "POST", "/api/v1/backup/import", &auth, Some(&bad.to_string()),
    );
    assert_eq!(status, 400, "invalid config rejected: {body}");

    let mut bad = export.clone();
    bad["config"]["websites"] = json!([
        {"id":"a","slug":"same","kind":"path","path":fx.root.join("site")},
        {"id":"b","slug":"same","kind":"path","path":fx.root.join("site")}
    ]);
    let (status, _, _) = http(
        fx.port, "POST", "/api/v1/backup/import", &auth, Some(&bad.to_string()),
    );
    assert_eq!(status, 400, "duplicate slug rejected");

    let mut bad = export.clone();
    bad["service_states"] = json!([{"id":"nope","enabled":true}]);
    let (status, _, _) = http(
        fx.port, "POST", "/api/v1/backup/import", &auth, Some(&bad.to_string()),
    );
    assert_eq!(status, 400, "unknown service rejected");

    // Cookie-authenticated import without CSRF -> 403.
    let cookie = format!("nodeva_session={token}");
    let (status, _, _) = http(
        fx.port,
        "POST",
        "/api/v1/backup/import",
        &[("Cookie", &cookie)],
        Some(&export.to_string()),
    );
    assert_eq!(status, 403, "CSRF enforced on import");
    let _ = csrf;

    // Config untouched after all those failures.
    let (status, _, body) = http(fx.port, "GET", "/api/v1/backup/export", &auth, None);
    assert_eq!(status, 200);
    let after: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(after["config"]["port"], export["config"]["port"]);
    assert_eq!(after["config"]["websites"], export["config"]["websites"]);
    assert_eq!(after["pending_restart"], false);

    // Valid import: add a website (applies live), change the port
    // (restart-only), smuggle a password hash (must be ignored).
    let mut good = export.clone();
    good["config"]["websites"] = json!([
        {"id":"site1","slug":"hello","name":"Hello","kind":"path",
         "path":fx.root.join("site"),"enabled":true,"public":true}
    ]);
    good["config"]["port"] = json!(fx.port + 1);
    good["config"]["admin_password_hash"] = json!("$argon2id$v=19$m=19456,t=2,p=1$AAAA$BBBB");
    let (status, _, body) = http(
        fx.port, "POST", "/api/v1/backup/import", &auth, Some(&good.to_string()),
    );
    assert_eq!(status, 200, "valid import: {body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["restart_required"], true, "port change needs restart: {v}");
    assert!(
        v["pending_restart"].as_array().unwrap().iter().any(|f| f == "port"),
        "pending lists port: {v}"
    );
    assert!(
        v["applied"].as_array().unwrap().iter().any(|f| f == "websites"),
        "websites applied live: {v}"
    );
    assert_eq!(v["password_preserved"], true);
    assert!(
        v["ignored_secret_fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "admin_password_hash"),
        "smuggled hash reported ignored: {v}"
    );

    // Website serves live on the old port; export round-trips the
    // pending port + website; password still the original.
    let (status, _, body) = http(fx.port, "GET", "/sites/hello/", &[], None);
    assert_eq!(status, 200, "imported public site live: {body}");
    assert!(body.contains("hi"));
    let (status, _, body) = http(fx.port, "GET", "/api/v1/backup/export", &auth, None);
    assert_eq!(status, 200);
    let roundtrip: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(roundtrip["config"]["port"], fx.port + 1);
    assert_eq!(roundtrip["config"]["websites"][0]["slug"], "hello");
    assert_eq!(roundtrip["pending_restart"], true);
    assert!(!body.contains("$argon2id$"));
    let (token2, _, _) = login(fx.port);
    assert!(!token2.is_empty(), "original password still works after import");
    cleanup(&fx);
}

#[test]
fn tls_listener_fingerprint_stable_across_restart() {
    let _guard = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = nodeva_engine::stop_server(); // in case a prior test panicked
    let fx = fixture();
    let tls_port = free_port();
    let mut cfg = phase5_config(&fx);
    cfg.tls_enabled = true;
    cfg.tls_port = tls_port;
    cfg.validate().unwrap();
    nodeva_engine::start_server(cfg.clone()).unwrap();

    // Cert materialised privately in the data dir.
    assert!(fx.data.join("tls/cert.pem").is_file());
    assert!(fx.data.join("tls/key.pem").is_file());

    let (token, _, _) = login(fx.port);
    let bearer = format!("Bearer {token}");
    let (status, _, body) = http(
        fx.port,
        "GET",
        "/api/v1/status",
        &[("Authorization", &bearer)],
        None,
    );
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["tls"]["enabled"], true);
    assert_eq!(v["tls"]["port"], tls_port);
    let fingerprint = v["tls"]["fingerprint_sha256"].as_str().unwrap().to_string();
    assert_eq!(fingerprint.len(), 64);

    // TLS port accepts TCP; plain HTTP to it does not get an HTTP
    // response (handshake failure closes the connection).
    let mut stream = TcpStream::connect(("127.0.0.1", tls_port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    assert!(
        !String::from_utf8_lossy(&buf).contains("200"),
        "plain HTTP must not be served on the TLS port"
    );

    // Restart reuses the same cert: fingerprint identical.
    nodeva_engine::stop_server().unwrap();
    nodeva_engine::start_server(cfg).unwrap();
    let (token, _, _) = login(fx.port);
    let bearer = format!("Bearer {token}");
    let (status, _, body) = http(
        fx.port,
        "GET",
        "/api/v1/status",
        &[("Authorization", &bearer)],
        None,
    );
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["tls"]["fingerprint_sha256"], fingerprint, "stable fingerprint");
    cleanup(&fx);
}

#[test]
fn legacy_delete_and_rename_root_dot_rejected() {
    let _guard = SERVER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = nodeva_engine::stop_server(); // in case a prior test panicked
    let fx = fixture();
    std::fs::write(fx.root.join("keep.txt"), b"keep").unwrap();
    nodeva_engine::start_server(phase5_config(&fx)).unwrap();
    let (token, _, _) = login(fx.port);
    let bearer = format!("Bearer {token}");
    let auth: [(&str, &str); 1] = [("Authorization", &bearer)];

    for path in [".", "./", ""] {
        let (status, _, body) = http(
            fx.port,
            "POST",
            "/api/delete",
            &auth,
            Some(&json!({"path": path}).to_string()),
        );
        assert_eq!(status, 403, "delete {path:?} refused: {body}");
    }
    let (status, _, _) = http(
        fx.port,
        "POST",
        "/api/rename",
        &auth,
        Some(&json!({"from": ".", "to": "moved"}).to_string()),
    );
    assert_eq!(status, 403, "rename root refused");
    assert!(fx.root.join("keep.txt").is_file(), "root contents intact");
    cleanup(&fx);
}

#[test]
fn tls_config_validation() {
    let fx = fixture();
    let mut cfg = phase5_config(&fx);
    cfg.tls_enabled = true;
    cfg.tls_port = cfg.port;
    assert!(cfg.validate().is_err(), "tls_port == port rejected");
    cfg.tls_port = 443;
    assert!(cfg.validate().is_err(), "privileged tls_port rejected");
    cfg.tls_port = 8443;
    assert!(cfg.validate().is_ok());
    // Phase 6 bounds on previously-unbounded fields.
    cfg.session_ttl_secs = 0;
    assert!(cfg.validate().is_err(), "session ttl 0 rejected");
    cfg.session_ttl_secs = 3600;
    cfg.max_upload_bytes = 0;
    assert!(cfg.validate().is_err(), "upload cap 0 rejected");
    cfg.max_upload_bytes = 1024;
    cfg.admin_password_hash = "plaintext".into();
    assert!(cfg.validate().is_err(), "non-Argon2id hash rejected");
    let _ = std::fs::remove_dir_all(&fx.base);
}
