//! Standalone NODEVA engine for development and testing on a PC/VM.
//! The Android app uses the same code through JNI (see jni_bridge.rs).
//!
//! Usage:
//!   nodeva-engine --root ./shared --port 8787 [--lan] [--read-only]
//!   nodeva-engine --shared-root Docs=/home/me/docs --shared-root Media=/mnt/media
//!   nodeva-engine --root ./shared --max-transfers 2 --transfer-timeout 30
//!   nodeva-engine --root ./shared --site portfolio=./site --site blog=./blog:public
//!   nodeva-engine --root ./shared --media-root ./music --media-root ./movies
//!   nodeva-engine --root ./shared --disable-service media --thumbnails
//! `--site slug=path[:public]` hosts a static site at /sites/{slug}/;
//! `--media-root path` adds a media library root (repeatable).
//!   NODEVA_ADMIN_PASSWORD=... nodeva-engine --root ./shared
//! If no password env var is set, a random one is generated and printed
//! once (development convenience only; the Android setup flow generates
//! the credential on-device and shows it once).
//!
//! `--root` is the legacy single root (id "shared"). `--shared-root
//! name=path` may be repeated for Phase 2 multi-root sharing; the root id
//! is a slug of the name. SAF roots only exist on Android.

use nodeva_engine::config::{
    Config, MediaConfig, RootKind, ServiceToggle, ServicesConfig, SharedRoot, WebsiteConfig,
};
use nodeva_engine::perf::PerfConfig;
use std::path::PathBuf;

fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { "root".to_string() } else { out }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut root = PathBuf::from("./nodeva-shared");
    let mut shared_roots: Vec<SharedRoot> = Vec::new();
    let mut port: u16 = 8787;
    let mut tls = false;
    let mut tls_port: u16 = 8443;
    let mut lan = false;
    let mut read_only = false;
    let mut max_transfers: usize = 4;
    let mut transfer_timeout: u64 = 120;
    let mut websites: Vec<WebsiteConfig> = Vec::new();
    let mut media_roots: Vec<SharedRoot> = Vec::new();
    let mut services = ServicesConfig::default();
    let mut media = MediaConfig::default();
    let mut thumbnail_cache_dir: Option<PathBuf> = None;
    let mut perf = PerfConfig::default();
    let mut data_dir: Option<PathBuf> = Some(PathBuf::from("./nodeva-data"));
    let mut i = 1;
    let next = |args: &[String], i: &mut usize, flag: &str| -> String {
        *i += 1;
        match args.get(*i) {
            Some(v) => v.clone(),
            None => {
                eprintln!("{flag} needs a value");
                std::process::exit(2);
            }
        }
    };
    while i < args.len() {
        match args[i].as_str() {
            "--root" => root = PathBuf::from(next(&args, &mut i, "--root")),
            "--shared-root" => {
                let spec = next(&args, &mut i, "--shared-root");
                let (name, path) = match spec.split_once('=') {
                    Some((n, p)) if !n.is_empty() && !p.is_empty() => (n.to_string(), p.to_string()),
                    _ => {
                        eprintln!("--shared-root expects name=path, got: {spec}");
                        std::process::exit(2);
                    }
                };
                // De-duplicate ids from equal slugs.
                let base = slug(&name);
                let mut id = base.clone();
                let mut n = 2;
                while shared_roots.iter().any(|r: &SharedRoot| r.id == id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                shared_roots.push(SharedRoot {
                    id,
                    name,
                    kind: RootKind::Path,
                    path: Some(PathBuf::from(path)),
                    tree_uri: None,
                    read_only: false,
                });
            }
            "--port" => {
                let v = next(&args, &mut i, "--port");
                port = v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid port: {v}");
                    std::process::exit(2);
                });
            }
            "--lan" => lan = true,
            "--tls" => tls = true,
            "--tls-port" => {
                let v = next(&args, &mut i, "--tls-port");
                tls_port = v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid tls port: {v}");
                    std::process::exit(2);
                });
                tls = true;
            }
            "--read-only" => read_only = true,
            "--max-transfers" => {
                let v = next(&args, &mut i, "--max-transfers");
                max_transfers = v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --max-transfers: {v}");
                    std::process::exit(2);
                });
            }
            "--transfer-timeout" => {
                let v = next(&args, &mut i, "--transfer-timeout");
                transfer_timeout = v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --transfer-timeout: {v}");
                    std::process::exit(2);
                });
            }
            "--site" => {
                // --site slug=path[:public]
                let spec = next(&args, &mut i, "--site");
                let (slug, rest) = match spec.split_once('=') {
                    Some((s, p)) if !s.is_empty() && !p.is_empty() => (s.to_string(), p.to_string()),
                    _ => {
                        eprintln!("--site expects slug=path[:public], got: {spec}");
                        std::process::exit(2);
                    }
                };
                let (path, public) = match rest.strip_suffix(":public") {
                    Some(p) => (p.to_string(), true),
                    None => (rest, false),
                };
                websites.push(WebsiteConfig {
                    id: format!("site-{slug}"),
                    name: slug.clone(),
                    slug,
                    kind: RootKind::Path,
                    path: Some(PathBuf::from(path)),
                    tree_uri: None,
                    enabled: true,
                    public,
                });
            }
            "--media-root" => {
                let path = next(&args, &mut i, "--media-root");
                let name = PathBuf::from(&path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format!("media{}", media_roots.len() + 1));
                let base = slug(&name);
                let mut id = base.clone();
                let mut n = 2;
                while media_roots.iter().any(|r: &SharedRoot| r.id == id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                media_roots.push(SharedRoot {
                    id,
                    name,
                    kind: RootKind::Path,
                    path: Some(PathBuf::from(path)),
                    tree_uri: None,
                    read_only: true,
                });
            }
            "--disable-service" => {
                let id = next(&args, &mut i, "--disable-service");
                let toggle = Some(ServiceToggle { enabled: false });
                match id.as_str() {
                    "file_server" => services.file_server = toggle,
                    "websites" => services.websites = toggle,
                    "media" => services.media = toggle,
                    "api" => services.api = toggle,
                    "dashboard" => services.dashboard = toggle,
                    "cloud" => services.cloud = toggle,
                    other => {
                        eprintln!("unknown service: {other}");
                        std::process::exit(2);
                    }
                }
            }
            "--thumbnails" => media.thumbnails_enabled = true,
            // Phase 5 perf flags (standalone mirror of config `perf`).
            "--lite-mode" => perf.lite_mode = true,
            "--worker-threads" => {
                let v = next(&args, &mut i, "--worker-threads");
                perf.worker_threads = v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --worker-threads: {v}");
                    std::process::exit(2);
                });
            }
            "--transfer-buffer-kib" => {
                let v = next(&args, &mut i, "--transfer-buffer-kib");
                perf.transfer_buffer_kib = v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --transfer-buffer-kib: {v}");
                    std::process::exit(2);
                });
            }
            "--log-level" => perf.log_level = next(&args, &mut i, "--log-level"),
            "--diagnostics-interval-secs" => {
                let v = next(&args, &mut i, "--diagnostics-interval-secs");
                perf.diagnostics_interval_secs = v.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --diagnostics-interval-secs: {v}");
                    std::process::exit(2);
                });
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next(&args, &mut i, "--data-dir")));
            }
            "--thumbnail-cache-dir" => {
                thumbnail_cache_dir = Some(PathBuf::from(next(&args, &mut i, "--thumbnail-cache-dir")));
            }
            "--help" | "-h" => {
                println!("Usage: nodeva-engine [--root PATH] [--shared-root name=path]... [--site slug=path[:public]]... [--media-root PATH]... [--disable-service ID]... [--thumbnails] [--thumbnail-cache-dir PATH] [--data-dir PATH] [--port N] [--lan] [--tls] [--tls-port N] [--read-only] [--max-transfers N] [--transfer-timeout SECS] [--lite-mode] [--worker-threads N] [--transfer-buffer-kib N] [--log-level info|warn|error] [--diagnostics-interval-secs N]");
                return;
            }
            other => {
                eprintln!("unknown arg: {other}");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let password = match std::env::var("NODEVA_ADMIN_PASSWORD") {
        Ok(p) if !p.is_empty() => p,
        _ => {
            let generated = nodeva_engine::auth::new_session_token()[..16].to_string();
            println!("Generated admin password (shown once): {generated}");
            generated
        }
    };
    let hash = nodeva_engine::auth::hash_password(&password).expect("argon2 hash");
    let config = Config {
        port,
        lan_enabled: lan,
        root_dir: root,
        shared_roots,
        max_concurrent_transfers: max_transfers,
        transfer_timeout_secs: transfer_timeout,
        admin_username: "admin".into(),
        admin_password_hash: hash,
        read_only,
        max_connections: 32,
        session_ttl_secs: 12 * 3600,
        max_upload_bytes: 2 * 1024 * 1024 * 1024,
        file_server_enabled: true,
        api_enabled: true,
        services,
        websites,
        media_roots,
        media,
        thumbnail_cache_dir,
        data_dir,
        cloud: Default::default(),
        perf,
        tls_enabled: tls,
        tls_port,
    };
    match nodeva_engine::start_server(config) {
        Ok(status) => {
            println!("NODEVA engine running: {status}");
            println!("Web admin: http://127.0.0.1:{port}/  (login: admin)");
            if tls {
                println!(
                    "HTTPS (self-signed): https://127.0.0.1:{tls_port}/  (fingerprint in status JSON above)"
                );
                if lan {
                    println!("WARNING: LAN HTTP is cleartext; prefer HTTPS.");
                }
            }
            println!("Press Ctrl+C to stop.");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        Err(e) => {
            eprintln!("failed to start: {e}");
            std::process::exit(1);
        }
    }
}
