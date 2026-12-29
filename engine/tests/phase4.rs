//! Phase 4 Personal Cloud tests: core sync engine (temp dirs, real
//! files) + real HTTP against the real router.

use nodeva_engine::cloud::manager::{CloudManager, SyncOptions};
use nodeva_engine::cloud::SyncPair;
use nodeva_engine::config::Config;
use nodeva_engine::state::AppState;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn password_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| nodeva_engine::auth::hash_password("test-password").unwrap())
}

struct Fx {
    #[allow(dead_code)]
    base: PathBuf,
    a: PathBuf,
    b: PathBuf,
    data: PathBuf,
}

fn fixture() -> Fx {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("nodeva-phase4-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (a, b, data) = (base.join("a"), base.join("b"), base.join("data"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    Fx { base, a, b, data }
}

fn config(fx: &Fx) -> Config {
    serde_json::from_value(json!({
        "port": 18788,
        "root_dir": fx.a,
        "admin_username": "admin",
        "admin_password_hash": password_hash(),
        "data_dir": fx.data,
        "shared_roots": [
            {"id":"root-a","name":"A","kind":"path","path":fx.a,"tree_uri":null,"read_only":false},
            {"id":"root-b","name":"B","kind":"path","path":fx.b,"tree_uri":null,"read_only":false}
        ]
    }))
    .unwrap()
}

fn manager(fx: &Fx) -> std::sync::Arc<CloudManager> {
    let cfg = config(fx);
    cfg.validate().unwrap();
    CloudManager::new(&cfg)
}

fn pair(direction: &str, conflict: &str, deletion: &str) -> SyncPair {
    serde_json::from_value(json!({
        "name": "test pair",
        "source_root_id": "root-a",
        "dest_root_id": "root-b",
        "direction": direction,
        "conflict_policy": conflict,
        "deletion_policy": deletion
    }))
    .unwrap()
}

fn write(path: &Path, content: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

fn set_mtime(path: &Path, secs: i64) {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let times = [
        libc::timespec { tv_sec: secs, tv_nsec: 0 },
        libc::timespec { tv_sec: secs, tv_nsec: 0 },
    ];
    let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0) };
    assert_eq!(rc, 0, "utimensat {path:?}");
}

fn run(mgr: &CloudManager, id: &str) -> nodeva_engine::cloud::manager::RunState {
    mgr.run_sync(id, SyncOptions::default()).unwrap()
}

#[test]
fn first_sync_dry_run_and_to_nodeva() {
    let fx = fixture();
    write(&fx.a.join("docs/hello.txt"), b"hello");
    write(&fx.a.join("photo.bin"), &[1u8; 1000]);
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("to_nodeva", "ask", "never")).unwrap();
    assert!(!p.id.is_empty(), "opaque id assigned");

    // Dry-run changes nothing.
    let plan = mgr.dry_run(&p.id).unwrap();
    assert_eq!(plan.add.len(), 2, "plan: {:?}", plan.add);
    assert!(!fx.b.join("docs/hello.txt").exists(), "dry-run must not copy");
    assert!(mgr.history().is_empty(), "dry-run writes no history");

    let state = run(&mgr, &p.id);
    assert_eq!(state.status, "ok", "{:?}", state.messages);
    assert_eq!(state.added, 2);
    assert_eq!(read(&fx.b.join("docs/hello.txt")), b"hello");
    assert_eq!(read(&fx.b.join("photo.bin")).len(), 1000);
    // Second run: everything unchanged, manifest adopted.
    let state = run(&mgr, &p.id);
    assert_eq!(state.added + state.updated, 0);
    assert_eq!(state.skipped, 2);
    let (entries, total) = mgr.manifest_page(&p.id, 0, 10).unwrap();
    assert_eq!(total, 2);
    assert!(entries.iter().all(|e| e.hash.len() == 64 && e.state == "synced"));
    assert_eq!(mgr.pair(&p.id).unwrap().last_status, "ok");
    assert_eq!(mgr.history().len(), 2);
}

#[test]
fn one_way_from_nodeva_and_two_way() {
    let fx = fixture();
    write(&fx.b.join("from-b.txt"), b"B");
    write(&fx.a.join("only-a.txt"), b"A");
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("from_nodeva", "ask", "never")).unwrap();
    let state = run(&mgr, &p.id);
    assert_eq!(state.status, "ok", "{:?}", state.messages);
    assert_eq!(read(&fx.a.join("from-b.txt")), b"B", "B -> A propagated");
    assert!(!fx.b.join("only-a.txt").exists(), "A-only file not pushed against direction");

    // Two-way: edits on both sides propagate.
    let fx2 = fixture();
    write(&fx2.a.join("x.txt"), b"x1");
    write(&fx2.b.join("y.txt"), b"y1");
    let mgr2 = manager(&fx2);
    let p2 = mgr2.create_pair(pair("two_way", "ask", "never")).unwrap();
    run(&mgr2, &p2.id);
    assert_eq!(read(&fx2.b.join("x.txt")), b"x1");
    assert_eq!(read(&fx2.a.join("y.txt")), b"y1");
    write(&fx2.a.join("x.txt"), b"x2-longer");
    write(&fx2.b.join("y.txt"), b"y2-longer");
    let state = run(&mgr2, &p2.id);
    assert_eq!(state.updated, 2, "{:?}", state.messages);
    assert_eq!(read(&fx2.b.join("x.txt")), b"x2-longer");
    assert_eq!(read(&fx2.a.join("y.txt")), b"y2-longer");
}

#[test]
fn modified_same_size_and_mtime_drift() {
    let fx = fixture();
    write(&fx.a.join("f.txt"), b"aaaa");
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("to_nodeva", "ask", "never")).unwrap();
    run(&mgr, &p.id);
    // mtime drift only, same content: hash confirms, no copy.
    set_mtime(&fx.a.join("f.txt"), 1_700_000_000);
    let state = run(&mgr, &p.id);
    assert_eq!(state.updated, 0, "mtime-only drift must not copy: {:?}", state.messages);
    // Same size, different content, newer mtime: hash detects change.
    write(&fx.a.join("f.txt"), b"bbbb");
    set_mtime(&fx.a.join("f.txt"), 1_700_000_100);
    let state = run(&mgr, &p.id);
    assert_eq!(state.updated, 1);
    assert_eq!(read(&fx.b.join("f.txt")), b"bbbb");
}

#[test]
fn renamed_file_is_moved_not_copied() {
    let fx = fixture();
    write(&fx.a.join("old-name.txt"), b"rename me please");
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("two_way", "ask", "never")).unwrap();
    run(&mgr, &p.id);
    std::fs::rename(fx.a.join("old-name.txt"), fx.a.join("new-name.txt")).unwrap();
    let plan = mgr.dry_run(&p.id).unwrap();
    assert_eq!(plan.moves.len(), 1, "moves: {:?}", plan.moves);
    let state = run(&mgr, &p.id);
    assert_eq!(state.moved, 1, "{:?}", state.messages);
    assert!(!fx.b.join("old-name.txt").exists());
    assert_eq!(read(&fx.b.join("new-name.txt")), b"rename me please");
}

#[test]
fn deletion_never_default_and_propagate_needs_confirm() {
    // never: surviving copy kept, quietly.
    let fx = fixture();
    write(&fx.a.join("keep.txt"), b"keep");
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("two_way", "ask", "never")).unwrap();
    run(&mgr, &p.id);
    std::fs::remove_file(fx.a.join("keep.txt")).unwrap();
    let state = run(&mgr, &p.id);
    assert_eq!(state.deleted, 0);
    assert!(fx.b.join("keep.txt").exists(), "never policy keeps the other side");

    // propagate: without confirm_deletions nothing is deleted;
    // dry-run shows it; with confirmation it deletes.
    let fx2 = fixture();
    write(&fx2.a.join("gone.txt"), b"gone");
    let mgr2 = manager(&fx2);
    let p2 = mgr2.create_pair(pair("two_way", "ask", "propagate")).unwrap();
    run(&mgr2, &p2.id);
    std::fs::remove_file(fx2.a.join("gone.txt")).unwrap();
    let plan = mgr2.dry_run(&p2.id).unwrap();
    assert_eq!(plan.delete.len(), 1, "dry-run shows deletion");
    let state = run(&mgr2, &p2.id);
    assert_eq!(state.deleted, 0, "unconfirmed deletion must not happen");
    assert!(fx2.b.join("gone.txt").exists());
    let state = mgr2
        .run_sync(&p2.id, SyncOptions { confirm_deletions: true, ..Default::default() })
        .unwrap();
    assert_eq!(state.deleted, 1);
    assert!(!fx2.b.join("gone.txt").exists());
}

#[test]
fn case_collision_and_invalid_names_never_overwrite() {
    let fx = fixture();
    write(&fx.a.join("Report.txt"), b"upper");
    write(&fx.a.join("report.txt"), b"lower");
    write(&fx.a.join("trailing .txt"), b"bad name"); // trailing space in stem is fine; make truly invalid:
    write(&fx.a.join("bad-name.txt "), b"trailing space");
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("to_nodeva", "ask", "never")).unwrap();
    let state = run(&mgr, &p.id);
    assert!(state.conflicts >= 2, "case collision conflicts: {:?}", state.messages);
    assert!(!fx.b.join("Report.txt").exists() && !fx.b.join("report.txt").exists(),
        "colliding files are not copied over each other");
    assert!(!fx.b.join("bad-name.txt ").exists(), "invalid filename rejected");
    assert!(mgr.conflicts().iter().any(|c| c.reason == "case_collision"));
}

#[test]
fn conflict_ask_pending_and_resolve_keep_both() {
    let fx = fixture();
    write(&fx.a.join("doc.txt"), b"version-a");
    write(&fx.b.join("doc.txt"), b"version-b");
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("two_way", "ask", "never")).unwrap();
    let state = run(&mgr, &p.id);
    assert_eq!(state.status, "conflict");
    assert_eq!(read(&fx.a.join("doc.txt")), b"version-a", "no silent overwrite");
    assert_eq!(read(&fx.b.join("doc.txt")), b"version-b");
    let conflicts = mgr.conflicts();
    assert_eq!(conflicts.len(), 1);
    mgr.resolve_conflict(&conflicts[0].id, "keep_both").unwrap();
    assert!(mgr.conflicts().is_empty());
    // B keeps its original; A's version lands as a conflict copy.
    assert_eq!(read(&fx.b.join("doc.txt")), b"version-b");
    let copies: Vec<_> = std::fs::read_dir(&fx.b)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.contains("(conflict "))
        .collect();
    assert_eq!(copies.len(), 1, "conflict copy: {copies:?}");
    assert!(copies[0].ends_with(".txt"), "extension preserved: {}", copies[0]);
    assert_eq!(read(&fx.b.join(&copies[0])), b"version-a");
}

#[test]
fn conflict_resolve_keep_local_and_keep_remote() {
    for (resolution, expected) in [("keep_local", &b"local-wins"[..]), ("keep_remote", &b"remote-wins"[..])] {
        let fx = fixture();
        write(&fx.a.join("f.txt"), b"base");
        let mgr = manager(&fx);
        let p = mgr.create_pair(pair("two_way", "ask", "never")).unwrap();
        run(&mgr, &p.id);
        write(&fx.a.join("f.txt"), b"local-wins");
        write(&fx.b.join("f.txt"), b"remote-wins");
        let state = run(&mgr, &p.id);
        assert_eq!(state.conflicts, 1, "{resolution}");
        let conflict = mgr.conflicts()[0].clone();
        mgr.resolve_conflict(&conflict.id, resolution).unwrap();
        assert_eq!(read(&fx.a.join("f.txt")), expected, "{resolution} A");
        assert_eq!(read(&fx.b.join("f.txt")), expected, "{resolution} B");
        // Stable afterwards.
        let state = run(&mgr, &p.id);
        assert_eq!(state.conflicts, 0);
    }
}

#[test]
fn conflict_policies_and_newest_threshold() {
    // keep_both policy during sync.
    let fx = fixture();
    write(&fx.a.join("f.txt"), b"aaa");
    write(&fx.b.join("f.txt"), b"bbb");
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("two_way", "keep_both", "never")).unwrap();
    let state = run(&mgr, &p.id);
    assert_eq!(state.conflicts, 1);
    assert_eq!(read(&fx.b.join("f.txt")), b"bbb");
    assert!(std::fs::read_dir(&fx.b).unwrap().flatten().any(|e| {
        e.file_name().to_string_lossy().contains("(conflict ")
    }));

    // newest with clear mtime gap wins; near-equal mtimes ask.
    let fx2 = fixture();
    write(&fx2.a.join("f.txt"), b"base");
    let mgr2 = manager(&fx2);
    let p2 = mgr2.create_pair(pair("two_way", "newest", "never")).unwrap();
    run(&mgr2, &p2.id);
    write(&fx2.a.join("f.txt"), b"newer-a");
    write(&fx2.b.join("f.txt"), b"older-b");
    set_mtime(&fx2.a.join("f.txt"), 1_700_001_000);
    set_mtime(&fx2.b.join("f.txt"), 1_700_000_000);
    run(&mgr2, &p2.id);
    assert_eq!(read(&fx2.b.join("f.txt")), b"newer-a", "newest wins beyond threshold");
    write(&fx2.a.join("f.txt"), b"edit-a2");
    write(&fx2.b.join("f.txt"), b"edit-b2");
    set_mtime(&fx2.a.join("f.txt"), 1_700_002_000);
    set_mtime(&fx2.b.join("f.txt"), 1_700_002_001); // 1s apart: clock-skew territory
    let state = run(&mgr2, &p2.id);
    assert_eq!(state.conflicts, 1, "ambiguous newest becomes pending conflict");
    assert_eq!(read(&fx2.a.join("f.txt")), b"edit-a2");
    assert_eq!(read(&fx2.b.join("f.txt")), b"edit-b2");
}

#[test]
fn cancel_mid_copy_preserves_original_and_recovers() {
    let fx = fixture();
    write(&fx.a.join("big.bin"), &vec![7u8; 8 * 1024 * 1024]);
    write(&fx.b.join("big.bin"), b"original");
    // First sync would conflict (both added, different) — use
    // keep_local so the copy actually happens, then cancel it.
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("to_nodeva", "keep_local", "never")).unwrap();
    let mgr2 = mgr.clone();
    let pair_id = p.id.clone();
    let hook = std::sync::Arc::new(move |bytes: u64| {
        if bytes > 1024 * 1024 {
            mgr2.cancel_pair(&pair_id);
        }
    });
    let state = mgr
        .run_sync(&p.id, SyncOptions { progress_hook: Some(hook), ..Default::default() })
        .unwrap();
    assert_eq!(state.status, "cancelled", "{:?}", state.messages);
    assert_eq!(read(&fx.b.join("big.bin")), b"original", "original preserved on cancel");
    assert!(!fx.b.join("big.bin.nodeva-part").exists(), "temp cleaned up");
    // Restart recovery: a fresh manager over the same data dir sees a
    // consistent manifest and completes the sync.
    let mgr3 = manager(&fx);
    assert_eq!(mgr3.pairs().len(), 1, "pair persisted across restart");
    let state = run(&mgr3, &p.id);
    assert_eq!(state.status, "ok", "{:?}", state.messages);
    assert_eq!(read(&fx.b.join("big.bin")).len(), 8 * 1024 * 1024);
}

#[test]
fn storage_exhaustion_and_write_failure_cleanup() {
    let fx = fixture();
    write(&fx.a.join("big.bin"), &vec![1u8; 100_000]);
    write(&fx.a.join("small.txt"), b"small");
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("to_nodeva", "ask", "never")).unwrap();
    // Quota smaller than big.bin: that file errors, the rest syncs.
    let state = mgr
        .run_sync(&p.id, SyncOptions { dest_quota_bytes: Some(10_000), ..Default::default() })
        .unwrap();
    assert_eq!(state.status, "partial");
    assert!(state.messages.iter().any(|m| m.contains("insufficient_storage")), "{:?}", state.messages);
    assert!(!fx.b.join("big.bin").exists());
    assert_eq!(read(&fx.b.join("small.txt")), b"small");

    // Write failure: dest parent path is blocked by a regular file.
    let fx2 = fixture();
    write(&fx2.a.join("sub/file.txt"), b"data");
    write(&fx2.b.join("sub"), b"i am a file, not a dir");
    let mgr2 = manager(&fx2);
    let p2 = mgr2.create_pair(pair("to_nodeva", "ask", "never")).unwrap();
    let state = run(&mgr2, &p2.id);
    assert_eq!(state.errors, 1, "{:?}", state.messages);
    assert_eq!(read(&fx2.b.join("sub")), b"i am a file, not a dir", "existing file untouched");
}

#[test]
fn missing_root_and_invalid_manifest_are_graceful() {
    let fx = fixture();
    write(&fx.a.join("f.txt"), b"x");
    let mgr = manager(&fx);
    // Unknown root rejected at create; state unchanged (rollback).
    let mut bad = pair("to_nodeva", "ask", "never");
    bad.dest_root_id = "nope".into();
    assert!(mgr.create_pair(bad).is_err());
    assert!(mgr.pairs().is_empty(), "failed create rolled back");
    let p = mgr.create_pair(pair("to_nodeva", "ask", "never")).unwrap();
    run(&mgr, &p.id);
    // Corrupt the manifest: sync must abort and not overwrite it.
    let manifest_path = fx.data.join("cloud/manifests").join(format!("{}.jsonl", p.id));
    std::fs::write(&manifest_path, "garbage\n").unwrap();
    let state = run(&mgr, &p.id);
    assert_eq!(state.status, "error");
    assert!(state.messages.iter().any(|m| m.contains("manifest_corrupt")), "{:?}", state.messages);
    assert_eq!(std::fs::read_to_string(&manifest_path).unwrap(), "garbage\n", "corrupt manifest untouched");
    std::fs::remove_file(&manifest_path).unwrap();
    // Revoked/missing root: dest dir deleted.
    std::fs::remove_dir_all(&fx.b).unwrap();
    let state = run(&mgr, &p.id);
    assert_eq!(state.status, "error");
    assert!(state.messages.iter().any(|m| m.contains("root_unavailable")), "{:?}", state.messages);
    assert_eq!(mgr.pair(&p.id).unwrap().last_status, "error");
}

#[test]
fn large_directory_and_large_file() {
    let fx = fixture();
    for i in 0..2000 {
        write(&fx.a.join(format!("dir{}/file{i}.txt", i % 20)), format!("content {i}").as_bytes());
    }
    let big: Vec<u8> = (0..16 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    write(&fx.a.join("big.bin"), &big);
    let mgr = manager(&fx);
    let p = mgr.create_pair(pair("to_nodeva", "ask", "never")).unwrap();
    let state = run(&mgr, &p.id);
    assert_eq!(state.status, "ok", "{:?}", state.messages);
    assert_eq!(state.added, 2001);
    assert_eq!(read(&fx.b.join("big.bin")), big, "streamed copy byte-identical");
    let (_entries, total) = mgr.manifest_page(&p.id, 0, 5).unwrap();
    assert_eq!(total, 2001);
    // Incremental: one change among 2001.
    write(&fx.a.join("dir3/file3.txt"), b"changed!");
    let state = run(&mgr, &p.id);
    assert_eq!(state.updated, 1);
    assert_eq!(read(&fx.b.join("dir3/file3.txt")), b"changed!");
}

#[test]
fn pause_blocks_and_scheduler_tick() {
    let fx = fixture();
    write(&fx.a.join("f.txt"), b"x");
    let mgr = manager(&fx);
    let mut scheduled = pair("to_nodeva", "ask", "never");
    scheduled.schedule = nodeva_engine::cloud::Schedule::Every30m;
    let p = mgr.create_pair(scheduled).unwrap();
    mgr.pause_all().unwrap();
    assert!(mgr.run_sync(&p.id, SyncOptions::default()).is_err(), "paused blocks start");
    assert!(mgr.scheduler_tick(true, nodeva_engine::cloud::now_unix()).is_empty(), "paused: no tick");
    mgr.resume().unwrap();
    let started = mgr.scheduler_tick(true, nodeva_engine::cloud::now_unix());
    assert_eq!(started, vec![p.id.clone()], "due pair started by scheduler");
    // Wait for the async run to land.
    for _ in 0..100 {
        if fx.b.join("f.txt").exists() && mgr.active_runs().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(read(&fx.b.join("f.txt")), b"x");
    // Cloud service stopped: tick does nothing.
    assert!(mgr.scheduler_tick(false, nodeva_engine::cloud::now_unix() + 99999).is_empty());
}

// ---------- HTTP ----------

struct Server {
    port: u16,
    token: String,
    csrf: String,
    cookie: String,
    fx: Fx,
}

fn start_http(extra: Value) -> Server {
    let fx = fixture();
    write(&fx.a.join("hello.txt"), b"hello cloud");
    let mut cfg = json!({
        "port": 18789,
        "root_dir": fx.a,
        "admin_username": "admin",
        "admin_password_hash": password_hash(),
        "data_dir": fx.data,
        "shared_roots": [
            {"id":"root-a","name":"A","kind":"path","path":fx.a,"tree_uri":null,"read_only":false},
            {"id":"root-b","name":"B","kind":"path","path":fx.b,"tree_uri":null,"read_only":false}
        ]
    });
    if let (Value::Object(base), Value::Object(extra)) = (&mut cfg, extra) {
        for (k, v) in extra {
            base.insert(k, v);
        }
    }
    let config: Config = serde_json::from_value(cfg).unwrap();
    config.validate().unwrap();
    let state = AppState::new(config);
    let app = nodeva_engine::api::build_router(state);
    let (tx, rx) = std::sync::mpsc::channel::<u16>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                .await
                .unwrap();
        });
    });
    let port = rx.recv().unwrap();
    let mut server = Server { port, token: String::new(), csrf: String::new(), cookie: String::new(), fx };
    let (status, headers, body) = server.request(
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username":"admin","password":"test-password"}).to_string()),
    );
    assert_eq!(status, 200, "login: {}", String::from_utf8_lossy(&body));
    let value: Value = serde_json::from_slice(&body).unwrap();
    server.token = value["token"].as_str().unwrap().to_string();
    server.csrf = value["csrf_token"].as_str().unwrap().to_string();
    server.cookie = headers.get("set-cookie").and_then(|c| c.split(';').next()).unwrap_or_default().to_string();
    server
}

type Resp = (u16, std::collections::HashMap<String, String>, Vec<u8>);

fn parse_response(raw: &[u8]) -> Resp {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("headers");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.lines();
    let status: u16 = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).unwrap();
    let mut headers = std::collections::HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let mut body = raw[split + 4..].to_vec();
    if headers.get("transfer-encoding").map(|v| v.contains("chunked")).unwrap_or(false) {
        let mut out = Vec::new();
        let mut rest = &body[..];
        loop {
            let Some(nl) = rest.windows(2).position(|w| w == b"\r\n") else { break };
            let size = usize::from_str_radix(String::from_utf8_lossy(&rest[..nl]).trim(), 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            out.extend_from_slice(&rest[nl + 2..nl + 2 + size]);
            rest = &rest[nl + 2 + size + 2..];
        }
        body = out;
    }
    (status, headers, body)
}

impl Server {
    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Resp {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(15))).unwrap();
        let body = body.unwrap_or("");
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        if !body.is_empty() {
            req.push_str("Content-Type: application/json\r\n");
        }
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(body);
        stream.write_all(req.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        parse_response(&raw)
    }
    fn auth(&self, method: &str, path: &str, body: Option<&str>) -> (u16, Value) {
        let bearer = format!("Bearer {}", self.token);
        let (status, _, bytes) = self.request(method, path, &[("Authorization", &bearer)], body);
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

#[test]
fn http_cloud_api_auth_csrf_replay_and_gating() {
    let s = start_http(json!({}));
    // Unauthorized.
    let (status, _, _) = s.request("GET", "/api/v1/cloud/status", &[], None);
    assert_eq!(status, 401);
    let (status, value) = s.auth("GET", "/api/v1/cloud/status", None);
    assert_eq!(status, 200, "{value}");
    assert_eq!(value["running"], true);
    // Cloud is registered in the service manager.
    let (status, value) = s.auth("GET", "/api/v1/services/cloud", None);
    assert_eq!(status, 200);
    assert_eq!(value["service"]["id"], "cloud");

    // Cookie mutation without CSRF -> 403.
    let (status, _, _) = s.request(
        "POST",
        "/api/v1/sync/pairs",
        &[("Cookie", &s.cookie)],
        Some(&json!({"name":"x","source_root_id":"root-a","dest_root_id":"root-b"}).to_string()),
    );
    assert_eq!(status, 403, "CSRF enforced on cloud mutations");
    // With CSRF -> 201.
    let (status, _, body) = s.request(
        "POST",
        "/api/v1/sync/pairs",
        &[("Cookie", &s.cookie), ("X-CSRF-Token", &s.csrf)],
        Some(&json!({"name":"x","source_root_id":"root-a","dest_root_id":"root-b","direction":"to_nodeva"}).to_string()),
    );
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&body));
    let pair_id = serde_json::from_slice::<Value>(&body).unwrap()["pair"]["id"].as_str().unwrap().to_string();

    // Dry-run then real start (wait).
    let (status, value) = s.auth(
        "POST",
        &format!("/api/v1/sync/pairs/{pair_id}/start"),
        Some(&json!({"dry_run": true}).to_string()),
    );
    assert_eq!(status, 200, "{value}");
    assert_eq!(value["plan"]["add"].as_array().unwrap().len(), 1);
    assert!(!s.fx.b.join("hello.txt").exists());

    // Replay protection: same nonce twice -> second rejected.
    let bearer = format!("Bearer {}", s.token);
    let ts = nodeva_engine::cloud::now_unix().to_string();
    let start_body = json!({"wait": true}).to_string();
    let (status, _, _) = s.request(
        "POST",
        &format!("/api/v1/sync/pairs/{pair_id}/start"),
        &[("Authorization", &bearer), ("X-Nodeva-Nonce", "nonce-1"), ("X-Nodeva-Timestamp", &ts)],
        Some(&start_body),
    );
    assert_eq!(status, 200, "first nonce use ok");
    assert_eq!(read(&s.fx.b.join("hello.txt")), b"hello cloud");
    let (status, _, body) = s.request(
        "POST",
        &format!("/api/v1/sync/pairs/{pair_id}/start"),
        &[("Authorization", &bearer), ("X-Nodeva-Nonce", "nonce-1"), ("X-Nodeva-Timestamp", &ts)],
        Some(&start_body),
    );
    assert_eq!(status, 400, "nonce reuse rejected");
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"], "nonce_reuse");

    // Manifest + history + conflicts endpoints.
    let (status, value) = s.auth("GET", &format!("/api/v1/sync/pairs/{pair_id}/manifest?offset=0&limit=1"), None);
    assert_eq!(status, 200);
    assert_eq!(value["total"], 1);
    let (status, value) = s.auth("GET", "/api/v1/sync/history", None);
    assert_eq!(status, 200);
    assert!(!value["history"].as_array().unwrap().is_empty());
    let (status, value) = s.auth("GET", "/api/v1/sync/conflicts", None);
    assert_eq!(status, 200);
    assert_eq!(value["conflicts"].as_array().unwrap().len(), 0);

    // PATCH + pause/resume.
    let (status, value) = s.auth(
        "PATCH",
        &format!("/api/v1/sync/pairs/{pair_id}"),
        Some(&json!({"schedule": "1h", "enabled": false}).to_string()),
    );
    assert_eq!(status, 200, "{value}");
    assert_eq!(value["pair"]["schedule"], "1h");
    let (status, _) = s.auth("POST", "/api/v1/cloud/pause", None);
    assert_eq!(status, 200);
    let (status, value) = s.auth("GET", "/api/v1/cloud/status", None);
    assert_eq!(status, 200);
    assert_eq!(value["paused"], true);
    let (status, _) = s.auth("POST", "/api/v1/cloud/resume", None);
    assert_eq!(status, 200);

    // Stop cloud service: cloud routes 503, service control still up.
    let (status, _) = s.auth("POST", "/api/v1/services/cloud/stop", None);
    assert_eq!(status, 200);
    let (status, value) = s.auth("GET", "/api/v1/cloud/status", None);
    assert_eq!(status, 503, "stopped cloud gates routes");
    assert_eq!(value["error"]["code"], "service_stopped");
    let (status, _) = s.auth("GET", "/api/v1/services", None);
    assert_eq!(status, 200, "service control reachable");
    let (status, _) = s.auth("POST", "/api/v1/services/cloud/start", None);
    assert_eq!(status, 200);
    let (status, _) = s.auth("GET", "/api/v1/cloud/status", None);
    assert_eq!(status, 200, "cloud back");

    // Delete pair.
    let (status, _) = s.auth("DELETE", &format!("/api/v1/sync/pairs/{pair_id}"), None);
    assert_eq!(status, 200);
    let (status, value) = s.auth("GET", "/api/v1/sync/pairs", None);
    assert_eq!(status, 200);
    assert_eq!(value["pairs"].as_array().unwrap().len(), 0);
}

#[test]
fn http_cloud_disabled_in_config() {
    let s = start_http(json!({"services": {"cloud": {"enabled": false}}}));
    let (status, value) = s.auth("GET", "/api/v1/cloud/status", None);
    assert_eq!(status, 503);
    assert_eq!(value["error"]["code"], "service_disabled");
    let (status, value) = s.auth("GET", "/api/v1/services/cloud", None);
    assert_eq!(status, 200);
    assert_eq!(value["service"]["status"], "disabled");
}
