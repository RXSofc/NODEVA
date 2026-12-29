//! Phase 3 integration tests: real HTTP against the real router on an
//! ephemeral port (raw TcpStream client, no extra dev-dependencies).

use nodeva_engine::config::Config;
use nodeva_engine::state::AppState;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn password_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| nodeva_engine::auth::hash_password("test-password").unwrap())
}

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    site: PathBuf,
    media: PathBuf,
}

fn fixture() -> Fixture {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("nodeva-phase3-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("shared");
    let site = base.join("site");
    let public_site = base.join("public-site");
    let media = base.join("media");
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::create_dir_all(site.join("sub")).unwrap();
    std::fs::create_dir_all(&public_site).unwrap();
    std::fs::create_dir_all(media.join("music/live")).unwrap();
    std::fs::create_dir_all(media.join("movies")).unwrap();
    std::fs::write(root.join("hello.txt"), b"hello nodeva").unwrap();
    std::fs::write(root.join("secret.txt"), b"top secret").unwrap();
    std::fs::write(site.join("index.html"), b"<h1>Portfolio</h1>").unwrap();
    std::fs::write(site.join("style.css"), b"body{color:red}").unwrap();
    std::fs::write(site.join("app.js"), b"console.log(1)").unwrap();
    std::fs::write(site.join("404.html"), b"<h1>Custom Not Found</h1>").unwrap();
    std::fs::write(site.join("sub/index.html"), b"<h1>Sub</h1>").unwrap();
    std::fs::write(site.join("img.png"), [0x89, b'P', b'N', b'G']).unwrap();
    std::fs::write(public_site.join("index.html"), b"<h1>Open</h1>").unwrap();
    std::fs::write(media.join("music/song.mp3"), b"ID3-fake-mp3-bytes-0123456789").unwrap();
    std::fs::write(media.join("music/live/track.flac"), b"fLaC-fake-flac-bytes").unwrap();
    std::fs::write(media.join("movies/clip.mp4"), b"\x00\x00\x00\x18ftypmp42-fake-video-bytes").unwrap();
    std::fs::write(media.join("notes.txt"), b"not media").unwrap();
    Fixture { base, root, site, media }
}

struct Server {
    port: u16,
    token: String,
    csrf: String,
    cookie: String,
    fixture: Fixture,
}

fn start(config_json: Value, fixture: Fixture) -> Server {
    let config: Config = serde_json::from_value(config_json).unwrap();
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
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
    });
    let port = rx.recv().unwrap();
    let mut server = Server { port, token: String::new(), csrf: String::new(), cookie: String::new(), fixture };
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
    server.cookie = headers
        .get("set-cookie")
        .and_then(|c| c.split(';').next())
        .unwrap_or_default()
        .to_string();
    server
}

fn default_server() -> Server {
    let fx = fixture();
    let config = json!({
        "port": 18787,
        "root_dir": fx.root,
        "admin_username": "admin",
        "admin_password_hash": password_hash(),
        "websites": [
            {"id":"site1","slug":"portfolio","name":"Portfolio","kind":"path","path":fx.site,"tree_uri":null,"enabled":true,"public":false},
            {"id":"site2","slug":"open","name":"Open","kind":"path","path":fx.base.join("public-site"),"tree_uri":null,"enabled":true,"public":true}
        ],
        "media_roots": [
            {"id":"media1","name":"Media","kind":"path","path":fx.media,"tree_uri":null,"read_only":true}
        ],
        "media": {"enabled":true,"thumbnails_enabled":false,"thumbnail_cache_max_items":128,"thumbnail_cache_max_bytes":8388608}
    });
    start(config, fx)
}

type Resp = (u16, std::collections::HashMap<String, String>, Vec<u8>);

fn raw_request(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Resp {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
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

fn parse_response(raw: &[u8]) -> Resp {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("response headers");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .expect("status line");
    let mut headers = std::collections::HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let mut body = raw[split + 4..].to_vec();
    if headers.get("transfer-encoding").map(|v| v.contains("chunked")).unwrap_or(false) {
        body = decode_chunked(&body);
    }
    (status, headers, body)
}

fn decode_chunked(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = data;
    loop {
        let Some(nl) = rest.windows(2).position(|w| w == b"\r\n") else { break };
        let size_str = String::from_utf8_lossy(&rest[..nl]).to_string();
        let Ok(size) = usize::from_str_radix(size_str.trim(), 16) else { break };
        if size == 0 {
            break;
        }
        let start = nl + 2;
        out.extend_from_slice(&rest[start..start + size]);
        rest = &rest[start + size + 2..];
    }
    out
}

impl Server {
    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&str>) -> Resp {
        raw_request(self.port, method, path, headers, body)
    }
    fn auth(&self, method: &str, path: &str) -> Resp {
        let bearer = format!("Bearer {}", self.token);
        self.request(method, path, &[("Authorization", &bearer)], None)
    }
    fn auth_body(&self, method: &str, path: &str, body: &str) -> Resp {
        let bearer = format!("Bearer {}", self.token);
        self.request(method, path, &[("Authorization", &bearer)], Some(body))
    }
    fn json(&self, method: &str, path: &str) -> (u16, Value) {
        let (status, _, body) = self.auth(method, path);
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }
}

fn body_text(body: &[u8]) -> String {
    String::from_utf8_lossy(body).to_string()
}

#[test]
fn services_lifecycle_gating() {
    let s = default_server();
    // Shape + auth.
    let (status, _, _) = s.request("GET", "/api/v1/services", &[], None);
    assert_eq!(status, 401, "unauthorized service list");
    let (status, value) = s.json("GET", "/api/v1/services");
    assert_eq!(status, 200);
    let services = value["services"].as_array().unwrap();
    assert_eq!(services.len(), 6);
    for svc in services {
        assert_eq!(svc["status"], "running", "{svc}");
        assert_eq!(svc["health"], "ok");
        assert!(svc["resources"]["ram_bytes"].is_null(), "no fabricated RAM");
        assert!(svc["active_connections"].is_number());
    }
    let (status, value) = s.json("GET", "/api/v1/services/media");
    assert_eq!(status, 200);
    assert_eq!(value["service"]["id"], "media");
    let (status, _) = s.json("GET", "/api/v1/services/bogus");
    assert_eq!(status, 404);

    // Cookie mutation without CSRF is refused; Bearer is exempt.
    let (status, _, _) =
        s.request("POST", "/api/v1/services/file_server/stop", &[("Cookie", &s.cookie)], None);
    assert_eq!(status, 403, "cookie stop without CSRF");
    let (status, _, _) = s.request(
        "POST",
        "/api/v1/services/file_server/stop",
        &[("Cookie", &s.cookie), ("X-CSRF-Token", &s.csrf)],
        None,
    );
    assert_eq!(status, 200, "cookie stop with CSRF");
    // File routes gated, auth/api/dashboard unaffected.
    let (status, value) = s.json("GET", "/api/v1/files");
    assert_eq!(status, 503);
    assert_eq!(value["error"]["code"], "service_stopped");
    let (status, _) = s.json("GET", "/api/files?path=");
    assert_eq!(status, 503, "legacy files gated too");
    let (status, _) = s.json("GET", "/api/v1/status");
    assert_eq!(status, 200, "api still up");
    let (status, _, _) = s.request("GET", "/", &[], None);
    assert_eq!(status, 200, "dashboard still up");
    let (status, _) = s.json("POST", "/api/v1/services/file_server/start");
    assert_eq!(status, 200);
    let (status, _) = s.json("GET", "/api/v1/files");
    assert_eq!(status, 200, "file server back");

    // Dashboard stop: UI 503, API fine.
    s.json("POST", "/api/v1/services/dashboard/stop");
    let (status, _, _) = s.request("GET", "/", &[], None);
    assert_eq!(status, 503);
    let (status, _) = s.json("GET", "/api/v1/status");
    assert_eq!(status, 200);
    s.json("POST", "/api/v1/services/dashboard/start");

    // Websites + media stop gate only their routes.
    s.json("POST", "/api/v1/services/websites/stop");
    let (status, _, _) = s.request("GET", "/sites/open/", &[], None);
    assert_eq!(status, 503);
    s.json("POST", "/api/v1/services/websites/start");
    let (status, _, _) = s.request("GET", "/sites/open/", &[], None);
    assert_eq!(status, 200);
    s.json("POST", "/api/v1/services/media/stop");
    let (status, _) = s.json("GET", "/api/v1/media");
    assert_eq!(status, 503);
    s.json("POST", "/api/v1/services/media/start");
    let (status, _) = s.json("GET", "/api/v1/media");
    assert_eq!(status, 200);

    // API stop: v1 gated except services/health/auth — no lock-out.
    s.json("POST", "/api/v1/services/api/stop");
    for path in ["/api/v1/status", "/api/v1/files", "/api/v1/media", "/api/v1/sites"] {
        let (status, _) = s.json("GET", path);
        assert_eq!(status, 503, "{path} gated while api stopped");
    }
    let (status, _) = s.json("GET", "/api/v1/services");
    assert_eq!(status, 200, "service control reachable");
    let (status, _) = s.json("GET", "/api/v1/session");
    assert_eq!(status, 200, "auth session reachable");
    let (status, _, _) = s.request("GET", "/api/v1/health", &[], None);
    assert_eq!(status, 200, "health reachable");
    let (status, _, _) = s.request(
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username":"admin","password":"test-password"}).to_string()),
    );
    assert_eq!(status, 200, "login reachable");
    let (status, _) = s.json("GET", "/api/status");
    assert_eq!(status, 200, "legacy status not gated by api");
    let (status, _) = s.json("POST", "/api/v1/services/api/start");
    assert_eq!(status, 200, "api restartable");
    let (status, _) = s.json("GET", "/api/v1/status");
    assert_eq!(status, 200);
}

#[test]
fn sites_serve_auth_public_cache_404_range_head() {
    let s = default_server();
    // Private site requires auth; public does not.
    let (status, _, _) = s.request("GET", "/sites/portfolio/", &[], None);
    assert_eq!(status, 401);
    let (status, headers, body) = s.request("GET", "/sites/open/", &[], None);
    assert_eq!(status, 200);
    assert!(body_text(&body).contains("Open"));
    assert!(headers["content-type"].starts_with("text/html"));

    let (status, headers, body) = s.auth("GET", "/sites/portfolio/");
    assert_eq!(status, 200);
    assert!(body_text(&body).contains("Portfolio"), "index.html default");
    let etag = headers["etag"].clone();
    assert!(headers.contains_key("last-modified"));
    // Conditional requests.
    let bearer = format!("Bearer {}", s.token);
    let (status, _, body) = s.request(
        "GET",
        "/sites/portfolio/",
        &[("Authorization", &bearer), ("If-None-Match", &etag)],
        None,
    );
    assert_eq!(status, 304, "ETag revalidation");
    assert!(body.is_empty());
    let (status, _, _) = s.request(
        "GET",
        "/sites/portfolio/",
        &[("Authorization", &bearer), ("If-Modified-Since", "Wed, 01 Jan 2042 00:00:00 GMT")],
        None,
    );
    assert_eq!(status, 304, "If-Modified-Since revalidation");

    // MIME + subdir index + custom 404.
    let (status, headers, _) = s.auth("GET", "/sites/portfolio/style.css");
    assert_eq!(status, 200);
    assert!(headers["content-type"].starts_with("text/css"));
    let (status, _, body) = s.auth("GET", "/sites/portfolio/sub/");
    assert_eq!(status, 200);
    assert!(body_text(&body).contains("Sub"));
    let (status, _, body) = s.auth("GET", "/sites/portfolio/nope.html");
    assert_eq!(status, 404);
    assert!(body_text(&body).contains("Custom Not Found"), "custom 404.html");

    // Traversal, encoded traversal, symlink escape.
    for path in ["/sites/portfolio/%2e%2e/secret.txt", "/sites/portfolio/sub/../../secret.txt"] {
        let (status, _, body) = s.auth("GET", path);
        assert!(status == 403 || status == 404, "{path} -> {status}");
        assert!(!body_text(&body).contains("top secret"));
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(s.fixture.root.join("secret.txt"), s.fixture.site.join("escape.txt"))
            .unwrap();
        let (status, _, body) = s.auth("GET", "/sites/portfolio/escape.txt");
        assert_eq!(status, 403, "symlink escape refused");
        assert!(!body_text(&body).contains("top secret"));
    }

    // Range + HEAD.
    let (status, headers, body) = s.request(
        "GET",
        "/sites/portfolio/style.css",
        &[("Authorization", &bearer), ("Range", "bytes=0-3")],
        None,
    );
    assert_eq!(status, 206);
    assert_eq!(body_text(&body), "body");
    assert_eq!(headers["content-range"], "bytes 0-3/15");
    let (status, _, _) = s.request(
        "GET",
        "/sites/portfolio/style.css",
        &[("Authorization", &bearer), ("Range", "bytes=999-1000")],
        None,
    );
    assert_eq!(status, 416);
    let (status, headers, body) = s.auth("HEAD", "/sites/portfolio/");
    assert_eq!(status, 200);
    assert!(body.is_empty(), "HEAD has no body");
    assert!(headers["content-length"].parse::<usize>().unwrap() > 0);
}

#[test]
fn sites_crud_validation_rollback() {
    let s = default_server();
    let (status, value) = s.json("GET", "/api/v1/sites");
    assert_eq!(status, 200);
    assert_eq!(value["sites"].as_array().unwrap().len(), 2);
    assert_eq!(value["persistence"], "runtime_only");

    // Invalid slug + duplicate slug + malformed JSON.
    let (status, _, body) = s.auth_body(
        "POST",
        "/api/v1/sites",
        &json!({"slug":"Bad Slug","kind":"path","path":s.fixture.site}).to_string(),
    );
    assert_eq!(status, 400);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["error"]["code"], "invalid_slug");
    let (status, _, _) = s.auth_body(
        "POST",
        "/api/v1/sites",
        &json!({"slug":"portfolio","kind":"path","path":s.fixture.site}).to_string(),
    );
    assert_eq!(status, 409, "duplicate slug");
    let (status, _, _) = s.auth_body("POST", "/api/v1/sites", "{not json");
    assert_eq!(status, 400, "malformed JSON");
    let (_, value) = s.json("GET", "/api/v1/sites");
    assert_eq!(value["sites"].as_array().unwrap().len(), 2, "rollback: nothing added");

    // Create -> serve -> patch public -> serve unauth -> delete.
    let (status, _, body) = s.auth_body(
        "POST",
        "/api/v1/sites",
        &json!({"slug":"mirror","name":"Mirror","kind":"path","path":s.fixture.site,"public":false})
            .to_string(),
    );
    assert_eq!(status, 201, "{}", body_text(&body));
    let created: Value = serde_json::from_slice(&body).unwrap();
    let id = created["site"]["id"].as_str().unwrap().to_string();
    let (status, _, _) = s.auth("GET", "/sites/mirror/");
    assert_eq!(status, 200);
    // Invalid patch rolls back.
    let (status, _, _) =
        s.auth_body("PATCH", &format!("/api/v1/sites/{id}"), &json!({"slug":"NOPE!"}).to_string());
    assert_eq!(status, 400);
    let (status, _, _) = s.auth("GET", "/sites/mirror/");
    assert_eq!(status, 200, "original slug intact after failed patch");
    let (status, _, _) =
        s.auth_body("PATCH", &format!("/api/v1/sites/{id}"), &json!({"public":true}).to_string());
    assert_eq!(status, 200);
    let (status, _, _) = s.request("GET", "/sites/mirror/", &[], None);
    assert_eq!(status, 200, "public after patch");
    let (status, _, _) = s.auth_body("PATCH", "/api/v1/sites/nope", &json!({"public":true}).to_string());
    assert_eq!(status, 404);
    let (status, _) = s.json("DELETE", &format!("/api/v1/sites/{id}"));
    assert_eq!(status, 200);
    let (status, _, _) = s.request("GET", "/sites/mirror/", &[], None);
    assert_eq!(status, 404, "deleted site no longer served");
}

#[test]
fn media_list_filter_search_sort_stream() {
    let s = default_server();
    let (status, value) = s.json("GET", "/api/v1/media");
    assert_eq!(status, 200);
    assert_eq!(value["total"], 3, "mp3+flac+mp4, notes.txt excluded: {value}");
    let (status, value) = s.json("GET", "/api/v1/media?type=audio");
    assert_eq!(status, 200);
    assert_eq!(value["total"], 2);
    assert!(value["items"].as_array().unwrap().iter().all(|i| i["kind"] == "audio"));
    let (_, value) = s.json("GET", "/api/v1/media?type=video");
    assert_eq!(value["total"], 1);
    assert_eq!(value["items"][0]["mime"], "video/mp4");
    // Recursive search finds nested file; browse is direct-children only.
    let (_, value) = s.json("GET", "/api/v1/media?q=track");
    assert_eq!(value["total"], 1);
    assert_eq!(value["items"][0]["relative"], "music/live/track.flac");
    let (_, value) = s.json("GET", "/api/v1/media?root=media1&path=music");
    assert_eq!(value["total"], 1, "browse music/ direct children only");
    assert_eq!(value["items"][0]["name"], "song.mp3");
    // Sort + pagination.
    let (_, value) = s.json("GET", "/api/v1/media?sort=size&limit=1&offset=0");
    assert_eq!(value["items"].as_array().unwrap().len(), 1);
    assert_eq!(value["total"], 3);
    let (_, value) = s.json("GET", "/api/v1/media?sort=recent");
    assert_eq!(value["total"], 3);
    let (status, _) = s.json("GET", "/api/v1/media?sort=bogus");
    assert_eq!(status, 400);
    let (status, _) = s.json("GET", "/api/v1/media?root=nope");
    assert_eq!(status, 404);
    let (status, _) = s.json("GET", "/api/v1/media?root=media1&path=../shared");
    assert_eq!(status, 403, "browse traversal refused");

    // Stream with Range/seek.
    let (_, value) = s.json("GET", "/api/v1/media?type=video");
    let id = value["items"][0]["id"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {}", s.token);
    let (status, headers, body) = s.request(
        "GET",
        &format!("/api/v1/media/{id}/stream"),
        &[("Authorization", &bearer), ("Range", "bytes=4-7")],
        None,
    );
    assert_eq!(status, 206);
    assert_eq!(body_text(&body), "ftyp");
    assert!(headers["content-range"].starts_with("bytes 4-7/"));
    assert_eq!(headers["content-type"], "video/mp4");
    let (status, _, _) = s.request("GET", &format!("/api/v1/media/{id}/stream"), &[], None);
    assert_eq!(status, 401, "stream requires auth");
    // Invalid / unknown ids.
    let (status, _) = s.json("GET", "/api/v1/media/!!!/stream");
    assert_eq!(status, 400, "malformed id");
    let unknown = nodeva_engine::ids::encode_file_id("gone-root", "x.mp3");
    let (status, _) = s.json("GET", &format!("/api/v1/media/{unknown}/stream"));
    assert_eq!(status, 404, "revoked/unknown root");
    // Thumbnail: honest 501 + placeholder hint.
    let (status, _, body) = s.auth("GET", &format!("/api/v1/media/{id}/thumbnail"));
    assert_eq!(status, 501);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["placeholder"], true);
    assert_eq!(value["error"]["code"], "thumbnails_disabled");
}

#[test]
fn health_and_status_shapes() {
    let s = default_server();
    let (status, _, body) = s.request("GET", "/api/v1/health", &[], None);
    assert_eq!(status, 200);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["status"], "ok");
    assert_eq!(value["version"], "1.0.0-rc.1");
    assert!(value.get("services").is_none(), "unauth health is minimal");
    let (status, value) = s.json("GET", "/api/v1/health");
    assert_eq!(status, 200);
    assert_eq!(value["services"].as_array().unwrap().len(), 6);
    assert_eq!(value["sites"]["count"], 2);
    assert_eq!(value["media"]["roots"], 1);
    let (status, value) = s.json("GET", "/api/v1/status");
    assert_eq!(status, 200);
    assert_eq!(value["services"]["file_server"], true, "legacy bool map preserved");
    assert_eq!(value["services_list"].as_array().unwrap().len(), 6);
    assert_eq!(value["sites"]["public"], 1);
    let (status, _) = s.json("GET", "/api/status");
    assert_eq!(status, 200, "legacy status preserved");
    let (status, _) = s.json("GET", "/api/v1/files");
    assert_eq!(status, 200, "phase2 files preserved");
}

#[test]
fn concurrent_site_requests() {
    let s = default_server();
    let port = s.port;
    let handles: Vec<_> = (0..16)
        .map(|_| {
            std::thread::spawn(move || {
                let (status, _, body) = raw_request(port, "GET", "/sites/open/", &[], None);
                assert_eq!(status, 200);
                assert!(body_text(&body).contains("Open"));
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn large_media_seek_and_simultaneous_transfer() {
    let fx = fixture();
    // Sparse 64 MiB media file with a marker at the very end.
    let big_media = fx.media.join("movies/big.mp4");
    {
        let mut f = std::fs::File::create(&big_media).unwrap();
        f.set_len(64 * 1024 * 1024).unwrap();
        use std::io::{Seek, SeekFrom};
        f.seek(SeekFrom::Start(64 * 1024 * 1024 - 6)).unwrap();
        f.write_all(b"END42!").unwrap();
    }
    // 8 MiB downloadable file in the shared root.
    std::fs::write(fx.root.join("big.bin"), vec![7u8; 8 * 1024 * 1024]).unwrap();
    let config = json!({
        "port": 18788,
        "root_dir": fx.root,
        "admin_username": "admin",
        "admin_password_hash": password_hash(),
        "max_concurrent_transfers": 1,
        "media_roots": [
            {"id":"media1","name":"Media","kind":"path","path":fx.media,"tree_uri":null,"read_only":true}
        ]
    });
    let s = start(config, fx);
    let (_, value) = s.json("GET", "/api/v1/media?q=big");
    let id = value["items"][0]["id"].as_str().unwrap().to_string();
    let bearer = format!("Bearer {}", s.token);
    let (status, headers, body) = s.request(
        "GET",
        &format!("/api/v1/media/{id}/stream"),
        &[("Authorization", &bearer), ("Range", "bytes=67108858-67108863")],
        None,
    );
    assert_eq!(status, 206, "seek to end of 64MiB media");
    assert_eq!(body_text(&body), "END42!");
    assert_eq!(headers["content-range"], "bytes 67108858-67108863/67108864");

    // Hold a download open (only transfer slot), media must still stream.
    let mut stream = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let req = format!(
        "GET /api/download?path=big.bin HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\n\r\n",
        s.token
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap();
    assert!(n > 0 && body_text(&buf[..n]).contains("200"), "download started");
    // Second transfer exceeds the limit of 1...
    let (status, _) = s.json("GET", "/api/download?path=hello.txt");
    assert_eq!(status, 503, "transfer limit while download held");
    // ...but media streaming is independent.
    let (status, _, body) = s.request(
        "GET",
        &format!("/api/v1/media/{id}/stream"),
        &[("Authorization", &bearer), ("Range", "bytes=0-3")],
        None,
    );
    assert_eq!(status, 206, "media streams during transfer");
    assert_eq!(body.len(), 4);
    drop(stream);
}

#[test]
fn login_rate_limit_and_malformed() {
    let s = default_server();
    let (status, _, _) = s.request("POST", "/api/v1/auth/login", &[], Some("{bad"));
    assert_eq!(status, 400, "malformed login JSON");
    for i in 0..5 {
        let (status, _, _) = s.request(
            "POST",
            "/api/v1/auth/login",
            &[],
            Some(&json!({"username":"admin","password":"wrong"}).to_string()),
        );
        assert_eq!(status, 401, "failure {i}");
    }
    let (status, _, body) = s.request(
        "POST",
        "/api/v1/auth/login",
        &[],
        Some(&json!({"username":"admin","password":"test-password"}).to_string()),
    );
    assert_eq!(status, 429, "locked after 5 failures: {}", body_text(&body));
}

#[test]
fn config_disabled_services_and_runtime_reenable() {
    let fx = fixture();
    let config = json!({
        "port": 18789,
        "root_dir": fx.root,
        "admin_username": "admin",
        "admin_password_hash": password_hash(),
        "file_server_enabled": false,
        "services": {"media": {"enabled": false}, "dashboard": {"enabled": false}},
        "media_roots": [
            {"id":"media1","name":"Media","kind":"path","path":fx.media,"tree_uri":null,"read_only":true}
        ]
    });
    let s = start(config, fx);
    let (_, value) = s.json("GET", "/api/v1/services");
    let by_id = |id: &str| {
        value["services"].as_array().unwrap().iter().find(|x| x["id"] == id).unwrap().clone()
    };
    assert_eq!(by_id("file_server")["status"], "disabled", "legacy field honoured");
    assert_eq!(by_id("media")["status"], "disabled");
    assert_eq!(by_id("dashboard")["status"], "disabled");
    assert_eq!(by_id("api")["status"], "running");
    let (status, value) = s.json("GET", "/api/v1/media");
    assert_eq!(status, 503);
    assert_eq!(value["error"]["code"], "service_disabled");
    let (status, _, _) = s.request("GET", "/", &[], None);
    assert_eq!(status, 503);
    // Runtime start re-enables (persistence decides next restart).
    let (status, _) = s.json("POST", "/api/v1/services/media/start");
    assert_eq!(status, 200);
    let (status, value) = s.json("GET", "/api/v1/media");
    assert_eq!(status, 200);
    assert_eq!(value["total"], 3);
}

#[test]
fn empty_media_roots_expose_nothing() {
    let fx = fixture();
    // Media files exist in the shared root but no media_roots configured:
    // they must NOT be exposed as media.
    std::fs::write(fx.root.join("song.mp3"), b"fake").unwrap();
    let config = json!({
        "port": 18790,
        "root_dir": fx.root,
        "admin_username": "admin",
        "admin_password_hash": password_hash()
    });
    let s = start(config, fx);
    let (status, value) = s.json("GET", "/api/v1/media");
    assert_eq!(status, 200);
    assert_eq!(value["total"], 0, "no implicit media from file roots");
}
