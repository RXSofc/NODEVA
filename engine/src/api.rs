//! HTTP API: legacy Phase 1 `/api/*` plus Phase 2 `/api/v1/*`.
//!
//! Contract notes (Kotlin/web layers are built against these):
//! - Every error is `{error:{code,message}}` with a snake_case `code`,
//!   on legacy endpoints too.
//! - Login returns `{ok,token,csrf_token,username}` and sets the
//!   `nodeva_session` cookie. Mutations (POST/PATCH/DELETE) authenticated
//!   by cookie must send `X-CSRF-Token`; Bearer auth is exempt.
//! - File ids are opaque: base64url-no-pad(`root_id + "\n" + ref`), see
//!   ids.rs. `GET /api/v1/files` without `parent_id` lists the roots
//!   themselves as folder entries; `q` filters names in the current
//!   directory only (not recursive); directories always sort first.
//! - Uploads are raw-body streaming, anti-overwrite (409 `conflict`),
//!   written via `.part` on path roots, and are NOT resumable.
//! - Directory copy is supported path-root -> path-root (recursive,
//!   bounded); other directory copy/move combinations return
//!   400 `unsupported`. File copy/move works across path/SAF roots by
//!   streaming through fds.
//! - Phase 3 services (file_server, websites, media, api, dashboard)
//!   share this listener; stopping one gates its route group with
//!   503 `service_disabled`/`service_stopped` and rejects new
//!   connections. Stopping `api` gates `/api/v1/*` EXCEPT service
//!   control, health and auth session/login, so it can always be
//!   started again (no permanent lock-out). Legacy `/api/*` file routes
//!   follow `file_server`, not `api`. Dashboard stop gates only the
//!   web UI (`/`, `/assets/*`); the API keeps working. Websites/media
//!   handlers live in websites::routes / media::routes.

use crate::auth::{constant_time_eq, csrf_ok, verify_password, Session};
use crate::config::SharedRoot;
use crate::files::{
    check_no_conflict, check_writable, filter_sort_paginate, list_dir, mime_for, mime_for_name,
    modified_unix_of, parse_range, resolve_in_root, validate_name, Capabilities, Entry, FileError,
    SortKey, DIR_MIME, SAF_DIR_MIME,
};
use crate::ids::{decode_file_id, encode_file_id};
use crate::saf::{self, SafEntry, SafError};
use crate::state::SharedState;
use crate::transfers::Transfer;
use axum::{
    body::Body,
    extract::{ConnectInfo, Path, Request, State},
    http::{header, HeaderMap, Method, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Json, Response},
    routing::{get, post},
    Extension, Router,
};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path as FsPath, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

const WEB_INDEX: &str = include_str!("../../web/index.html");
const WEB_CSS: &str = include_str!("../../web/styles/nodeva.css");
const WEB_JS: &str = include_str!("../../web/scripts/nodeva.js");
/// JSON request bodies are tiny control messages; cap them hard.
const MAX_JSON_BYTES: usize = 64 * 1024;
/// Bounds for recursive directory copy (path root -> path root).
const MAX_COPY_ENTRIES: usize = 10_000;
const MAX_COPY_DEPTH: usize = 32;

/// Gate one route group behind a Phase 3 service. Layers added later
/// run first (outermost), so groups below add gates before `require_auth`
/// to keep authentication the outermost check (401 before 503).
fn service_gate(
    router: Router<SharedState>,
    state: &SharedState,
    service_id: &'static str,
) -> Router<SharedState> {
    router.layer(middleware::from_fn_with_state(
        (state.clone(), service_id),
        service_gate_mw,
    ))
}

fn with_auth(router: Router<SharedState>, state: &SharedState) -> Router<SharedState> {
    router.layer(middleware::from_fn_with_state(state.clone(), require_auth))
}

/// Which listener a request arrived on. Injected as an extension by
/// the router variant (`build_router_with_transport`): the TLS
/// listener's router carries `secure: true`, which is what makes the
/// session cookie `Secure` and enables HSTS-style hardening headers.
/// Never derived from client-supplied headers (no X-Forwarded-Proto
/// trust — there is no reverse proxy in this deployment model).
#[derive(Clone, Copy, Debug, Default)]
pub struct TransportInfo {
    pub secure: bool,
}

pub fn build_router(state: SharedState) -> Router {
    build_router_with_transport(state, false)
}

pub fn build_router_with_transport(state: SharedState, secure: bool) -> Router {
    let semaphore = Arc::new(tokio::sync::Semaphore::new(state.config.max_connections));

    // Always reachable when authenticated, even with `api` stopped:
    // session, logout and service control (the way back in).
    let control = with_auth(
        Router::new()
            .route("/api/logout", post(logout))
            .route("/api/v1/auth/logout", post(logout))
            .route("/api/v1/session", get(session_info))
            // Phase 5 diagnostics: auth required, reachable even with
            // the `api` service stopped (like service control).
            .route("/api/v1/diagnostics", get(diagnostics))
            .route("/api/v1/services", get(services_list))
            .route("/api/v1/services/{id}", get(service_detail))
            .route("/api/v1/services/{id}/start", post(service_start))
            .route("/api/v1/services/{id}/stop", post(service_stop))
            // Phase 6 backup/restore: management plane like service
            // control (auth + CSRF on import via require_auth), so a
            // config that stops `api` can still be imported back.
            .route("/api/v1/backup/export", get(crate::backup::backup_export))
            .route("/api/v1/backup/import", post(crate::backup::backup_import)),
        &state,
    );

    // Legacy Phase 1 endpoints (paths/shapes preserved). File routes
    // follow file_server; status/logs stay up with the control plane.
    let legacy_files = with_auth(
        service_gate(
            Router::new()
                .route("/api/files", get(files_list_legacy))
                .route("/api/download", get(download_legacy))
                .route("/api/upload", post(upload_legacy))
                .route("/api/mkdir", post(mkdir_legacy))
                .route("/api/rename", post(rename_legacy))
                .route("/api/delete", post(delete_legacy)),
            &state,
            "file_server",
        ),
        &state,
    );
    let legacy_info = with_auth(
        Router::new()
            .route("/api/status", get(status))
            .route("/api/logs", get(logs)),
        &state,
    );

    // Phase 2 API v1 file routes: gated by api AND file_server.
    let v1_files = with_auth(
        service_gate(
            service_gate(
                Router::new()
                    .route("/api/v1/roots", get(roots))
                    .route("/api/v1/files", get(files_list_v1))
                    .route(
                        "/api/v1/files/{id}",
                        get(file_detail).patch(file_patch).delete(file_delete),
                    )
                    .route("/api/v1/download/{id}", get(download_v1))
                    .route("/api/v1/upload", post(upload_v1))
                    .route("/api/v1/directories", post(create_directory)),
                &state,
                "file_server",
            ),
            &state,
            "api",
        ),
        &state,
    );

    // Phase 2/3 API v1 non-file routes: gated by api only. Sites CRUD is
    // management plane (works while websites service is stopped so it can
    // be configured before starting); serving is gated by websites.
    let v1_api = with_auth(
        service_gate(
            Router::new()
                .route("/api/v1/status", get(status))
                .route("/api/v1/transfers", get(transfers_list))
                .route("/api/v1/transfers/{id}/cancel", post(transfer_cancel))
                .route("/api/v1/logs", get(logs))
                .route(
                    "/api/v1/sites",
                    get(crate::websites::routes::sites_list)
                        .post(crate::websites::routes::site_create),
                )
                .route(
                    "/api/v1/sites/{id}",
                    axum::routing::patch(crate::websites::routes::site_patch)
                        .delete(crate::websites::routes::site_delete),
                ),
            &state,
            "api",
        ),
        &state,
    );

    // Phase 4 Personal Cloud: gated by api AND cloud. Disabled or
    // stopped cloud -> 503 on every cloud/sync route.
    let v1_cloud = with_auth(
        service_gate(
            service_gate(
                Router::new()
                    .route("/api/v1/cloud/status", get(crate::cloud::routes::cloud_status))
                    .route("/api/v1/cloud/pause", post(crate::cloud::routes::cloud_pause))
                    .route("/api/v1/cloud/resume", post(crate::cloud::routes::cloud_resume))
                    .route(
                        "/api/v1/sync/pairs",
                        get(crate::cloud::routes::pairs_list)
                            .post(crate::cloud::routes::pair_create),
                    )
                    .route(
                        "/api/v1/sync/pairs/{id}",
                        axum::routing::patch(crate::cloud::routes::pair_patch)
                            .delete(crate::cloud::routes::pair_delete),
                    )
                    .route("/api/v1/sync/pairs/{id}/start", post(crate::cloud::routes::pair_start))
                    .route("/api/v1/sync/pairs/{id}/cancel", post(crate::cloud::routes::pair_cancel))
                    .route("/api/v1/sync/pairs/{id}/manifest", get(crate::cloud::routes::pair_manifest))
                    .route("/api/v1/sync/conflicts", get(crate::cloud::routes::conflicts_list))
                    .route(
                        "/api/v1/sync/conflicts/{id}/resolve",
                        post(crate::cloud::routes::conflict_resolve),
                    )
                    .route("/api/v1/sync/history", get(crate::cloud::routes::history_list)),
                &state,
                "cloud",
            ),
            &state,
            "api",
        ),
        &state,
    );

    // Media library: gated by api AND media.
    let v1_media = with_auth(
        service_gate(
            service_gate(
                Router::new()
                    .route("/api/v1/media", get(crate::media::routes::media_list))
                    .route(
                        "/api/v1/media/{id}/stream",
                        get(crate::media::routes::media_stream),
                    )
                    .route(
                        "/api/v1/media/{id}/thumbnail",
                        get(crate::media::routes::media_thumbnail),
                    ),
                &state,
                "media",
            ),
            &state,
            "api",
        ),
        &state,
    );

    // Hosted websites: auth is per-site (public sites skip it), so no
    // require_auth layer; the handler checks the session itself.
    let sites = service_gate(
        Router::new()
            .route("/sites/{slug}", get(crate::websites::handler::serve_site_root))
            .route("/sites/{slug}/", get(crate::websites::handler::serve_site_root))
            .route("/sites/{slug}/{*path}", get(crate::websites::handler::serve_site)),
        &state,
        "websites",
    );

    // Dashboard web UI.
    let dashboard = service_gate(
        Router::new()
            .route("/", get(|| async { html(WEB_INDEX) }))
            .route("/assets/nodeva.css", get(|| async { typed("text/css; charset=utf-8", WEB_CSS) }))
            .route("/assets/nodeva.js", get(|| async { typed("text/javascript; charset=utf-8", WEB_JS) })),
        &state,
        "dashboard",
    );

    Router::new()
        .route("/api/health", get(health))
        .route("/api/login", post(login))
        .route("/api/v1/health", get(health))
        .route("/api/v1/auth/login", post(login))
        .merge(control)
        .merge(legacy_files)
        .merge(legacy_info)
        .merge(v1_files)
        .merge(v1_api)
        .merge(v1_cloud)
        .merge(v1_media)
        .merge(sites)
        .merge(dashboard)
        .fallback(|uri: Uri| async move {
            err(StatusCode::NOT_FOUND, "not_found", &format!("no such route: {}", uri.path()))
        })
        .layer(middleware::from_fn_with_state(
            (state.clone(), semaphore),
            concurrency_guard,
        ))
        // Phase 6: transport marker (cookie Secure flag) + security
        // headers on every response, errors included. Layers added
        // last run outermost, so headers wrap auth/service errors too.
        .layer(middleware::from_fn(security_headers))
        .layer(Extension(TransportInfo { secure }))
        .with_state(state)
}

/// Phase 6 security headers. Admin/API/dashboard get the strict set;
/// hosted websites (`/sites/*`, user content) get nosniff + framing
/// protection without a CSP that would break arbitrary static sites
/// (same-origin trust for hosted sites is a documented residual).
/// No CORS headers are ever emitted: cross-origin browser reads are
/// denied by default, and there is no permissive `*` anywhere.
async fn security_headers(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let secure = req
        .extensions()
        .get::<TransportInfo>()
        .map(|t| t.secure)
        .unwrap_or(false);
    let is_site = path.starts_with("/sites/");
    let is_api = path.starts_with("/api/");
    let is_auth = path.contains("/auth/")
        || path.ends_with("/login")
        || path.ends_with("/logout")
        || path.ends_with("/session");
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    let set = |headers: &mut HeaderMap, name: &'static str, value: &'static str| {
        if let Ok(v) = axum::http::HeaderValue::from_str(value) {
            headers.insert(name, v);
        }
    };
    set(headers, "x-content-type-options", "nosniff");
    if is_site {
        set(headers, "x-frame-options", "SAMEORIGIN");
        set(headers, "referrer-policy", "strict-origin-when-cross-origin");
    } else {
        set(headers, "x-frame-options", "DENY");
        set(headers, "referrer-policy", "no-referrer");
        set(
            headers,
            "content-security-policy",
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self'; \
             object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
        );
        set(headers, "cross-origin-opener-policy", "same-origin");
        set(headers, "cross-origin-resource-policy", "same-origin");
        set(
            headers,
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(), payment=()",
        );
    }
    if is_auth {
        // Login/logout/session responses carry tokens: never cached.
        set(headers, "cache-control", "no-store");
    } else if is_api && !headers.contains_key(header::CACHE_CONTROL) {
        // API JSON defaults to no-store; streaming endpoints that set
        // their own Cache-Control (media/download) keep it.
        set(headers, "cache-control", "no-store");
    }
    let _ = secure; // HSTS deliberately omitted: see tls.rs docs.
    resp
}

fn html(body: &'static str) -> Response {
    typed("text/html; charset=utf-8", body)
}
fn typed(ct: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "no-cache")], body).into_response()
}

/// The one and only error shape: `{error:{code,message}}`.
pub(crate) fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": { "code": code, "message": message } }))).into_response()
}
/// Internal errors never echo OS/SAF detail to the client (Phase 6
/// audit: `e.to_string()` leaked filesystem paths and provider
/// internals, including on public website routes). The detail
/// argument is kept at call sites for future server-side logging;
/// the wire message is always the same generic string.
pub(crate) fn err_internal(_detail: &str) -> Response {
    err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error")
}
fn file_err(e: &FileError) -> Response {
    let status = match e {
        FileError::Traversal => StatusCode::FORBIDDEN,
        FileError::NotFound => StatusCode::NOT_FOUND,
        FileError::RootMissing => StatusCode::SERVICE_UNAVAILABLE,
        FileError::InvalidName => StatusCode::BAD_REQUEST,
    };
    err(status, e.code(), e.message())
}
fn saf_err(e: &SafError) -> Response {
    let status = match e.code.as_str() {
        "not_found" => StatusCode::NOT_FOUND,
        "root_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        "read_only" | "permission_denied" | "forbidden" => StatusCode::FORBIDDEN,
        "conflict" => StatusCode::CONFLICT,
        "unsupported" => StatusCode::BAD_REQUEST,
        "invalid_name" => StatusCode::BAD_REQUEST,
        _ => StatusCode::BAD_GATEWAY,
    };
    err(status, &e.code, &e.message)
}

// ---------- request helpers ----------

pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

pub(crate) fn query_map(uri: &Uri) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(q) = uri.query() {
        for pair in q.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

/// Read a JSON body with the 64 KiB cap and consistent error envelope
/// (Axum's Json extractor would answer plain-text rejections).
pub(crate) async fn read_json<T: serde::de::DeserializeOwned>(req: Request) -> Result<T, Response> {
    read_json_limited(req, MAX_JSON_BYTES).await
}

/// `read_json` with an explicit cap (backup import carries a whole
/// config). Phase 6: the body read is time-bounded (30 s) so a
/// slow-drip JSON body cannot hold a connection slot indefinitely,
/// and parse errors are generic (no serde internals on the wire).
pub(crate) async fn read_json_limited<T: serde::de::DeserializeOwned>(
    req: Request,
    max_bytes: usize,
) -> Result<T, Response> {
    let bytes = match tokio::time::timeout(
        Duration::from_secs(30),
        axum::body::to_bytes(req.into_body(), max_bytes),
    )
    .await
    {
        Ok(Ok(b)) => b,
        Ok(Err(_)) => {
            return Err(err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "JSON body exceeds size limit",
            ));
        }
        Err(_) => {
            return Err(err(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "request body timed out",
            ));
        }
    };
    serde_json::from_slice(&bytes)
        .map_err(|_| err(StatusCode::BAD_REQUEST, "invalid_json", "malformed JSON body"))
}

/// Run a blocking SAF/JNI call off the async workers.
pub(crate) async fn saf_blocking<T, F>(f: F) -> Result<T, Response>
where
    F: FnOnce() -> Result<T, SafError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(saf_err(&e)),
        Err(_) => Err(err_internal("SAF task failed")),
    }
}

// ---------- middleware ----------

async fn concurrency_guard(
    State((state, sem)): State<(SharedState, Arc<tokio::sync::Semaphore>)>,
    req: Request,
    next: Next,
) -> Response {
    let permit = match sem.try_acquire() {
        Ok(p) => p,
        Err(_) => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "too_many_connections",
                "too many concurrent connections",
            )
        }
    };
    state.inc_active();
    let resp = next.run(req).await;
    state.dec_active();
    drop(permit);
    resp
}

/// Phase 3 service gate: reject new connections with 503 when the
/// service is not running, otherwise count the connection for the whole
/// response-body lifetime (the guard moves into the body stream, so
/// streaming downloads/media/site files count until disconnect/end).
async fn service_gate_mw(
    State((state, service_id)): State<(SharedState, &'static str)>,
    req: Request,
    next: Next,
) -> Response {
    let guard = match state.services.acquire(service_id) {
        Some(g) => g,
        None => {
            let status = state
                .services
                .status_of(service_id)
                .map(|s| s.as_str())
                .unwrap_or("error");
            let code = if status == "disabled" { "service_disabled" } else { "service_stopped" };
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                code,
                &format!("service {service_id} is {status}"),
            );
        }
    };
    let resp = next.run(req).await;
    let (parts, body) = resp.into_parts();
    let stream = futures_util::StreamExt::map(body.into_data_stream(), move |chunk| {
        let _keep_alive = &guard;
        chunk
    });
    Response::from_parts(parts, Body::from_stream(stream))
}

/// Optional authentication check for routes where auth depends on the
/// resource (public vs private websites, health detail). Returns the
/// username when a valid cookie/Bearer session is present.
pub(crate) fn optional_auth(state: &SharedState, headers: &HeaderMap) -> Option<String> {
    let (token, _via_bearer) = session_token(headers)?;
    state
        .sessions
        .lock()
        .ok()
        .and_then(|mut s| s.validate(&token))
        .map(|s| s.username)
}

#[derive(Clone)]
struct AuthInfo {
    username: String,
    csrf_token: String,
}

/// `(token, via_bearer)`. Bearer wins when present, as in Phase 1.
pub(crate) fn session_token(headers: &HeaderMap) -> Option<(String, bool)> {
    if let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(t) = auth.strip_prefix("Bearer ") {
            return Some((t.trim().to_string(), true));
        }
    }
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookie.split(';') {
        if let Some(v) = part.trim().strip_prefix("nodeva_session=") {
            return Some((v.to_string(), false));
        }
    }
    None
}

fn is_mutation(method: &Method) -> bool {
    matches!(*method, Method::POST | Method::PATCH | Method::DELETE | Method::PUT)
}

async fn require_auth(State(state): State<SharedState>, mut req: Request, next: Next) -> Response {
    let (token, via_bearer) = match session_token(req.headers()) {
        Some(v) => v,
        None => {
            return err(StatusCode::UNAUTHORIZED, "unauthorized", "authentication required");
        }
    };
    let session: Option<Session> = state
        .sessions
        .lock()
        .ok()
        .and_then(|mut s| s.validate(&token));
    let session = match session {
        Some(s) => s,
        None => {
            return err(StatusCode::UNAUTHORIZED, "unauthorized", "authentication required");
        }
    };
    // CSRF: cookie auth is ambient, so mutations must prove intent with
    // the per-session token. Bearer auth carries no ambient credential
    // and is exempt. Login itself is a public route (exempt by design).
    if is_mutation(req.method()) && !via_bearer {
        let header_value = req
            .headers()
            .get("x-csrf-token")
            .and_then(|v| v.to_str().ok());
        if !csrf_ok(&session, header_value) {
            return err(
                StatusCode::FORBIDDEN,
                "csrf_failed",
                "missing or invalid X-CSRF-Token header",
            );
        }
    }
    req.extensions_mut().insert(AuthInfo {
        username: session.username,
        csrf_token: session.csrf_token,
    });
    next.run(req).await
}

// ---------- public ----------

/// Health: unauthenticated callers get the minimal `{status, version}`
/// (no sensitive detail); authenticated callers get service/site/media
/// counts. Reachable even when the `api` service is stopped.
async fn health(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    if optional_auth(&state, &headers).is_none() {
        return Json(json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
        }))
        .into_response();
    }
    let sites = state.websites_snapshot();
    Json(json!({
        "status": "ok",
        "service": "nodeva",
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_secs": state.uptime_secs(),
        "services": state.services.list(),
        "services_running": state.services.running_count(),
        "sites": {
            "count": sites.len(),
            "enabled": sites.iter().filter(|s| s.enabled).count(),
            "public": sites.iter().filter(|s| s.public).count(),
        },
        "media": {
            "roots": state.config.effective_media_roots().len(),
            "thumbnails_enabled": state.config.media.thumbnails_enabled,
            "thumbnail_cache_items": state.thumbnail_cache.len(),
        },
        "active_transfers": state.transfers.active_count(),
        "active_sessions": state.active_sessions(),
    }))
    .into_response()
}

// ---------- Phase 3 service control ----------

async fn diagnostics(State(state): State<SharedState>) -> Response {
    Json(state.diagnostics_json()).into_response()
}

async fn services_list(State(state): State<SharedState>) -> Response {
    Json(json!({ "services": state.services.list() })).into_response()
}

async fn service_detail(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    match state.services.snapshot(&id) {
        Some(mut service) => {
            service["events"] = json!(state.services.events.recent_for(&id, 20));
            Json(json!({ "service": service })).into_response()
        }
        None => err(StatusCode::NOT_FOUND, "not_found", "unknown service"),
    }
}

async fn service_start(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    service_action_response(&state, &id, "start")
}

async fn service_stop(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    service_action_response(&state, &id, "stop")
}

fn service_action_response(state: &SharedState, id: &str, action: &str) -> Response {
    if !state.services.is_known(id) {
        return err(StatusCode::NOT_FOUND, "not_found", "unknown service");
    }
    match state.service_action(id, action) {
        Ok(service) => Json(json!({ "ok": true, "service": service })).into_response(),
        Err(e) => err(StatusCode::CONFLICT, "service_error", &e),
    }
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

async fn login(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Extension(transport): Extension<TransportInfo>,
    req: Request,
) -> Response {
    let body: LoginBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    // Phase 6: bound credential sizes before any Argon2 work.
    if body.username.len() > 128 || body.password.len() > 1024 {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_credentials",
            "invalid username or password",
        );
    }
    let ip = addr.ip().to_string();
    if state.rate_limiter.lock().map(|mut r| r.is_locked(&ip)).unwrap_or(false) {
        state.log("warn", "auth", format!("login rate-limited for {ip}"));
        return err(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many failed attempts, try again later",
        );
    }
    // Phase 6: at most 2 concurrent Argon2 verifications. Parallel
    // guessing bursts (and Argon2 memory DoS) get 429 instead of
    // queueing on the blocking pool; the per-IP failure counter is
    // recorded before the next burst can start.
    let _login_permit = match state.login_permits.clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => {
            return err(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "too many login attempts in progress, try again shortly",
            );
        }
    };
    let user_ok = constant_time_eq(body.username.as_bytes(), state.config.admin_username.as_bytes());
    // Always run Argon2 verify (even for wrong username, and against
    // a dummy hash when no password is configured) to avoid timing
    // leaks. Phase 5: Argon2id (19 MiB, t=2) is CPU/memory heavy —
    // run it on the bounded blocking pool, not an async worker, so a
    // login cannot stall every other request.
    let password = body.password.clone();
    let hash = if state.config.admin_password_hash.starts_with("$argon2id$") {
        state.config.admin_password_hash.clone()
    } else {
        crate::auth::DUMMY_PASSWORD_HASH.to_string()
    };
    let pass_ok = tokio::task::spawn_blocking(move || verify_password(&password, &hash))
        .await
        .unwrap_or(false);
    if !(user_ok && pass_ok) {
        if let Ok(mut r) = state.rate_limiter.lock() {
            r.record_failure(&ip);
        }
        state.log("warn", "auth", format!("failed login from {ip}"));
        return err(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "invalid username or password",
        );
    }
    if let Ok(mut r) = state.rate_limiter.lock() {
        r.record_success(&ip);
    }
    let (token, csrf_token) = match state.sessions.lock() {
        Ok(mut s) => s.create(&body.username, Duration::from_secs(state.config.session_ttl_secs)),
        Err(_) => return err_internal("session store unavailable"),
    };
    state.log("info", "auth", format!("login ok from {ip}"));
    // Secure only over TLS: setting it on plain HTTP would make the
    // browser drop the cookie on the LAN HTTP origin entirely.
    let cookie = format!(
        "nodeva_session={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        state.config.session_ttl_secs,
        if transport.secure { "; Secure" } else { "" }
    );
    (
        [(header::SET_COOKIE, cookie)],
        Json(json!({
            "ok": true,
            "token": token,
            "csrf_token": csrf_token,
            "username": body.username,
        })),
    )
        .into_response()
}

// ---------- protected: session / status / roots / logs ----------

async fn logout(
    State(state): State<SharedState>,
    Extension(transport): Extension<TransportInfo>,
    headers: HeaderMap,
) -> Response {
    if let Some((t, _)) = session_token(&headers) {
        if let Ok(mut s) = state.sessions.lock() {
            s.revoke(&t);
        }
    }
    (
        [(
            header::SET_COOKIE,
            format!(
                "nodeva_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                if transport.secure { "; Secure" } else { "" }
            ),
        )],
        Json(json!({ "ok": true })),
    )
        .into_response()
}

async fn session_info(Extension(auth): Extension<AuthInfo>) -> Response {
    Json(json!({ "username": auth.username, "csrf_token": auth.csrf_token })).into_response()
}

fn root_available(root: &SharedRoot) -> bool {
    if root.is_saf() {
        saf::available()
    } else {
        root.path.as_ref().map(|p| p.is_dir()).unwrap_or(false)
    }
}

async fn roots(State(state): State<SharedState>) -> Response {
    let roots: Vec<_> = state
        .config
        .effective_roots()
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "kind": r.kind.as_str(),
                "read_only": r.effective_read_only(state.config.read_only),
                "available": root_available(r),
            })
        })
        .collect();
    Json(json!({ "roots": roots })).into_response()
}

async fn status(State(state): State<SharedState>) -> Response {
    let root = &state.config.root_dir;
    let (entries, used) = match list_dir(root) {
        Ok(list) => {
            let used: u64 = list.iter().map(|e| e.size).sum();
            (list.len(), used)
        }
        Err(_) => (0, 0),
    };
    let roots_json: Vec<_> = state
        .config
        .effective_roots()
        .iter()
        .map(|r| {
            json!({
                "id": r.id, "name": r.name, "kind": r.kind.as_str(),
                "read_only": r.effective_read_only(state.config.read_only),
                "available": root_available(r),
            })
        })
        .collect();
    let sites = state.websites_snapshot();
    Json(json!({
        "service": "nodeva",
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_secs": state.uptime_secs(),
        "diagnostics": state.diagnostics_json(),
        "port": state.config.port,
        "lan_enabled": state.config.lan_enabled,
        // Phase 6: TLS state + cert fingerprint + HTTP cleartext warning.
        "tls": state.tls_status_json(),
        "read_only": state.config.read_only,
        "active_sessions": state.active_sessions(),
        "active_requests": state.active_requests.load(std::sync::atomic::Ordering::Relaxed),
        "total_requests": state.total_requests.load(std::sync::atomic::Ordering::Relaxed),
        "active_transfers": state.transfers.active_count(),
        "max_concurrent_transfers": state.config.max_concurrent_transfers,
        "roots": roots_json,
        // Legacy boolean map kept for Phase 1/2 clients, now reflecting
        // real runtime service state; full detail in services_list.
        "services": {
            "file_server": state.services.is_running("file_server"),
            "rest_api": state.services.is_running("api"),
            "media_server": state.services.is_running("media"),
            "website_hosting": state.services.is_running("websites"),
            "dashboard": state.services.is_running("dashboard"),
            "personal_cloud": state.services.is_running("cloud")
        },
        "services_list": state.services.list(),
        "sites": {
            "count": sites.len(),
            "enabled": sites.iter().filter(|s| s.enabled).count(),
            "public": sites.iter().filter(|s| s.public).count(),
        },
        "media": {
            "roots": state.config.effective_media_roots().len(),
            "thumbnails_enabled": state.config.media.thumbnails_enabled,
            "thumbnail_cache_items": state.thumbnail_cache.len(),
            "thumbnail_cache_bytes": state.thumbnail_cache.total_bytes(),
        },
        "storage": { "root_entries": entries, "root_top_level_bytes": used }
    }))
    .into_response()
}

async fn logs(State(state): State<SharedState>) -> Response {
    // Serialize the bounded deque in place (no per-entry clone).
    #[derive(serde::Serialize)]
    struct Logs<'a> {
        logs: &'a std::collections::VecDeque<crate::state::LogEntry>,
    }
    match state.logs.lock() {
        Ok(entries) => Json(Logs { logs: &entries }).into_response(),
        Err(_) => Json(json!({ "logs": [] })).into_response(),
    }
}

async fn transfers_list(State(state): State<SharedState>) -> Response {
    Json(json!({ "transfers": state.transfers.list() })).into_response()
}

async fn transfer_cancel(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    match state.transfers.cancel(&id) {
        Some(info) => Json(json!({ "ok": true, "id": info.id, "transfer": info })).into_response(),
        None => err(StatusCode::NOT_FOUND, "not_found", "transfer not found"),
    }
}

// ---------- roots / entries ----------

fn file_server_guard(state: &SharedState) -> Result<(), Response> {
    // Route gating is done by the service middleware; this stays as a
    // defence-in-depth check inside handlers with the same error shape.
    if state.services.is_running("file_server") {
        Ok(())
    } else {
        let status = state
            .services
            .status_of("file_server")
            .map(|s| s.as_str())
            .unwrap_or("error");
        let code = if status == "disabled" { "service_disabled" } else { "service_stopped" };
        Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            code,
            &format!("service file_server is {status}"),
        ))
    }
}

/// Decode an opaque id into `(root, ref)`. Unknown root ids are a
/// graceful 404 `root_unavailable` (root removed/revoked since the id
/// was issued); malformed ids are 400 `invalid_id`.
fn resolve_id(state: &SharedState, id: &str) -> Result<(SharedRoot, String), Response> {
    let (root_id, reference) = decode_file_id(id).ok_or_else(|| {
        err(StatusCode::BAD_REQUEST, "invalid_id", "malformed file id")
    })?;
    let root = state.config.find_root(&root_id).ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "root_unavailable",
            "shared root no longer exists",
        )
    })?;
    Ok((root, reference))
}

fn root_entry(state: &SharedState, root: &SharedRoot) -> Entry {
    Entry {
        id: encode_file_id(&root.id, ""),
        name: root.name.clone(),
        is_dir: true,
        size: 0,
        modified_unix: 0,
        mime: DIR_MIME.to_string(),
        root_id: root.id.clone(),
        capabilities: Capabilities::for_entry(
            root.effective_read_only(state.config.read_only),
            true,
        ),
    }
}

/// Resolve a path-root ref to an absolute path inside the sandbox.
/// Symlink entries themselves are rejected (the root may be a symlink,
/// e.g. Android storage paths, but entries under it may not be), which
/// also keeps delete/rename from acting on a symlink target.
fn resolve_path_ref(root: &SharedRoot, reference: &str) -> Result<PathBuf, Response> {
    let base = root.path.clone().ok_or_else(|| {
        err(StatusCode::SERVICE_UNAVAILABLE, "root_unavailable", "path root has no path")
    })?;
    let resolved = resolve_in_root(&base, reference).map_err(|e| file_err(&e))?;
    if !reference.is_empty() {
        let candidate = base.join(reference.trim_start_matches('/'));
        if let Ok(meta) = std::fs::symlink_metadata(&candidate) {
            if meta.file_type().is_symlink() {
                return Err(err(
                    StatusCode::FORBIDDEN,
                    "symlink_not_allowed",
                    "symlink entries are not served",
                ));
            }
        }
    }
    Ok(resolved)
}

fn path_entry(
    state: &SharedState,
    root: &SharedRoot,
    reference: &str,
    abs: &FsPath,
    meta: &std::fs::Metadata,
) -> Entry {
    let is_dir = meta.is_dir();
    let name = if reference.is_empty() {
        root.name.clone()
    } else {
        abs.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| reference.rsplit('/').next().unwrap_or(reference).to_string())
    };
    Entry {
        id: encode_file_id(&root.id, reference),
        name: name.clone(),
        is_dir,
        size: if is_dir { 0 } else { meta.len() },
        modified_unix: modified_unix_of(meta),
        mime: if is_dir { DIR_MIME.to_string() } else { mime_for_name(&name).to_string() },
        root_id: root.id.clone(),
        capabilities: Capabilities::for_entry(
            root.effective_read_only(state.config.read_only),
            reference.is_empty(),
        ),
    }
}

fn saf_entry(state: &SharedState, root: &SharedRoot, raw: &SafEntry, is_root: bool) -> Entry {
    let is_dir = raw.mime == SAF_DIR_MIME;
    let mut caps = Capabilities::for_entry(
        root.effective_read_only(state.config.read_only),
        is_root,
    );
    // Lenient flags interpretation: an object of booleans from Kotlin can
    // only narrow capabilities, never widen them past read-only.
    if let Some(obj) = raw.flags.as_object() {
        let narrow = |key: &str, cap: &mut bool| {
            if let Some(v) = obj.get(key).and_then(|v| v.as_bool()) {
                *cap = *cap && v;
            }
        };
        narrow("rename", &mut caps.rename);
        narrow("delete", &mut caps.delete);
        narrow("move", &mut caps.r#move);
        narrow("copy", &mut caps.copy);
        narrow("write", &mut caps.write);
    }
    Entry {
        id: encode_file_id(&root.id, &raw.doc_id),
        name: if is_root && raw.name.is_empty() { root.name.clone() } else { raw.name.clone() },
        is_dir,
        size: if is_dir { 0 } else { raw.size },
        modified_unix: raw.modified_unix,
        mime: if is_dir { DIR_MIME.to_string() } else { raw.mime.clone() },
        root_id: root.id.clone(),
        capabilities: caps,
    }
}

fn tree_uri(root: &SharedRoot) -> Result<String, Response> {
    root.tree_uri.clone().ok_or_else(|| {
        err(StatusCode::SERVICE_UNAVAILABLE, "root_unavailable", "SAF root has no tree_uri")
    })
}

/// Stat one entry (root ref "" included).
async fn stat_entry(
    state: &SharedState,
    root: &SharedRoot,
    reference: &str,
) -> Result<Entry, Response> {
    if root.is_saf() {
        let uri = tree_uri(root)?;
        let doc = reference.to_string();
        let raw = saf_blocking(move || saf::stat(&uri, &doc)).await?;
        // stat("") must describe the tree root; make sure the returned
        // doc_id round-trips as the root ref when Kotlin echoes "".
        let mut entry = saf_entry(state, root, &raw, reference.is_empty());
        if reference.is_empty() {
            entry.id = encode_file_id(&root.id, "");
            entry.is_dir = true;
            entry.mime = DIR_MIME.to_string();
            if entry.name.is_empty() {
                entry.name = root.name.clone();
            }
        }
        Ok(entry)
    } else {
        let abs = resolve_path_ref(root, reference)?;
        let meta = std::fs::metadata(&abs).map_err(|_| {
            if reference.is_empty() {
                err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "root_unavailable",
                    "shared directory does not exist",
                )
            } else {
                err(StatusCode::NOT_FOUND, "not_found", "file not found")
            }
        })?;
        Ok(path_entry(state, root, reference, &abs, &meta))
    }
}

/// List children of a directory entry.
async fn list_entries(
    state: &SharedState,
    root: &SharedRoot,
    reference: &str,
) -> Result<Vec<Entry>, Response> {
    if root.is_saf() {
        let uri = tree_uri(root)?;
        let parent = reference.to_string();
        let raw = saf_blocking(move || saf::list_children(&uri, &parent)).await?;
        Ok(raw.iter().map(|r| saf_entry(state, root, r, false)).collect())
    } else {
        let abs = resolve_path_ref(root, reference)?;
        let meta = std::fs::metadata(&abs).map_err(|_| {
            if reference.is_empty() {
                err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "root_unavailable",
                    "shared directory does not exist",
                )
            } else {
                err(StatusCode::NOT_FOUND, "not_found", "directory not found")
            }
        })?;
        if !meta.is_dir() {
            return Err(err(StatusCode::BAD_REQUEST, "not_a_directory", "not a directory"));
        }
        let mut entries = Vec::new();
        let read = std::fs::read_dir(&abs).map_err(|e| err_internal(&e.to_string()))?;
        for item in read {
            let item = match item {
                Ok(i) => i,
                Err(_) => continue,
            };
            let name = item.file_name().to_string_lossy().to_string();
            // Skip symlink entries: they are not served (see resolve_path_ref).
            if item.file_type().map(|t| t.is_symlink()).unwrap_or(false) {
                continue;
            }
            let meta = match item.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let child_ref = if reference.is_empty() {
                name
            } else {
                format!("{reference}/{name}")
            };
            entries.push(path_entry(state, root, &child_ref, &item.path(), &meta));
        }
        Ok(entries)
    }
}

fn writable_guard(state: &SharedState, root: &SharedRoot) -> Result<(), Response> {
    check_writable(state.config.read_only, root.read_only).map_err(|code| {
        err(StatusCode::FORBIDDEN, code, "this root is read-only")
    })
}

async fn files_list_v1(State(state): State<SharedState>, uri: Uri) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let q = query_map(&uri);
    let sort = match q.get("sort").map(|s| s.as_str()) {
        None => SortKey::Name,
        Some(s) => match SortKey::parse(s) {
            Some(k) => k,
            None => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_query",
                    "sort must be name|size|modified",
                )
            }
        },
    };
    let ascending = match q.get("order").map(|s| s.as_str()) {
        None | Some("asc") => true,
        Some("desc") => false,
        Some(_) => {
            return err(StatusCode::BAD_REQUEST, "invalid_query", "order must be asc|desc");
        }
    };
    let offset: usize = match q.get("offset") {
        None => 0,
        Some(v) => match v.parse() {
            Ok(n) => n,
            Err(_) => return err(StatusCode::BAD_REQUEST, "invalid_query", "offset must be a number"),
        },
    };
    let limit: usize = match q.get("limit") {
        None => 200,
        Some(v) => match v.parse::<usize>() {
            Ok(n) if n >= 1 => n.min(1000),
            _ => return err(StatusCode::BAD_REQUEST, "invalid_query", "limit must be >= 1"),
        },
    };
    let parent_id = q.get("parent_id").filter(|s| !s.is_empty()).cloned();
    let entries = match &parent_id {
        None => state
            .config
            .effective_roots()
            .iter()
            .map(|r| root_entry(&state, r))
            .collect::<Vec<_>>(),
        Some(id) => {
            let (root, reference) = match resolve_id(&state, id) {
                Ok(v) => v,
                Err(r) => return r,
            };
            // Listing a file is a client error, not an empty list. For
            // SAF, listChildren on a file errors in the provider; stat
            // first only on path roots where it is cheap and exact.
            if !root.is_saf() {
                match stat_entry(&state, &root, &reference).await {
                    Ok(e) if !e.is_dir => {
                        return err(StatusCode::BAD_REQUEST, "not_a_directory", "not a directory");
                    }
                    Ok(_) => {}
                    Err(r) => return r,
                }
            }
            match list_entries(&state, &root, &reference).await {
                Ok(v) => v,
                Err(r) => return r,
            }
        }
    };
    let (page, total) = filter_sort_paginate(
        entries,
        q.get("q").map(|s| s.as_str()),
        sort,
        ascending,
        offset,
        limit,
    );
    Json(json!({
        "parent_id": parent_id,
        "entries": page,
        "total": total,
        "offset": offset,
        "limit": limit,
    }))
    .into_response()
}

async fn file_detail(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let (root, reference) = match resolve_id(&state, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    match stat_entry(&state, &root, &reference).await {
        Ok(entry) => Json(json!(entry)).into_response(),
        Err(r) => r,
    }
}

// ---------- transfers: download stream / upload pump ----------

/// Stream wrapper that accounts bytes, honours cancellation, releases
/// the transfer semaphore permit, and closes the underlying file/fd
/// when the body ends or the client disconnects (drop).
struct TransferStream<S> {
    inner: S,
    transfer: Arc<Transfer>,
    permit: Option<crate::transfers::TransferPermit>,
    done: bool,
}

impl<S> TransferStream<S> {
    fn finish(&mut self, status: &str) {
        if !self.done {
            self.done = true;
            self.transfer.finish(status);
            self.permit = None; // release the concurrency slot promptly
        }
    }
}

impl<S> Stream for TransferStream<S>
where
    S: Stream<Item = Result<axum::body::Bytes, std::io::Error>> + Unpin,
{
    type Item = Result<axum::body::Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.transfer.is_cancelled() && !self.done {
            self.finish("cancelled");
            return Poll::Ready(None);
        }
        match Pin::new(&mut self.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => {
                self.transfer.add_bytes(bytes.len() as u64);
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(Some(Err(e))) => {
                self.finish("failed");
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                self.finish("completed");
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S> Drop for TransferStream<S> {
    fn drop(&mut self) {
        // Body dropped: hyper may drop it once Content-Length bytes are
        // sent without polling to None, so a fully-sent download counts
        // as completed; anything short is a disconnect/cancel.
        if !self.done {
            let snap = self.transfer.snapshot();
            let status = if self.transfer.is_cancelled() {
                "cancelled"
            } else if snap.bytes_done >= snap.total_bytes {
                "completed"
            } else {
                "failed"
            };
            self.transfer.finish(status);
        }
    }
}

fn transfer_limit_err() -> Response {
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "transfer_limit",
        "too many concurrent transfers, try again shortly",
    )
}

/// Shared streaming download with Range. `file` may be a plain file or a
/// SAF fd wrapped in a File; seeking is attempted for Range requests and
/// a non-seekable fd with a non-zero start fails with 416 instead of
/// silently serving the wrong bytes.
async fn download_response(
    state: &SharedState,
    mut file: tokio::fs::File,
    len: u64,
    filename: &str,
    mime: &str,
    range_header: Option<&str>,
) -> Response {
    let range = range_header.and_then(|h| parse_range(h, len));
    let (start, end, partial) = match range {
        Some((s, e)) => (s, e, true),
        None => (0, len.saturating_sub(1), false),
    };
    if start > 0 && file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return err(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "range_not_satisfiable",
            "file is not seekable for this range",
        );
    }
    let take = if len == 0 { 0 } else { end - start + 1 };
    let (transfer, permit) = match state.transfers.try_begin("download", filename, take) {
        Ok(v) => v,
        Err(()) => return transfer_limit_err(),
    };
    let reader = ReaderStream::with_capacity(
        tokio::io::AsyncReadExt::take(file, take),
        state.config.perf.effective_transfer_buffer_bytes(),
    );
    let stream = TransferStream { inner: reader, transfer, permit: Some(permit), done: false };
    let safe_name: String = filename
        .chars()
        .filter(|c| *c != '"' && !c.is_control())
        .collect();
    let mut builder = Response::builder()
        .status(if partial { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK })
        .header(header::CONTENT_TYPE, mime.to_string())
        .header(header::CONTENT_LENGTH, take)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{safe_name}\""),
        );
    if partial {
        builder = builder.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    state.log("info", "files", format!("download {filename} ({take} bytes)"));
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| err_internal("body error"))
}

async fn download_v1(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let (root, reference) = match resolve_id(&state, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if reference.is_empty() {
        return err(StatusCode::BAD_REQUEST, "not_a_file", "cannot download a root");
    }
    let entry = match stat_entry(&state, &root, &reference).await {
        Ok(e) => e,
        Err(r) => return r,
    };
    if entry.is_dir {
        return err(StatusCode::BAD_REQUEST, "not_a_file", "cannot download a directory");
    }
    let file = if root.is_saf() {
        let uri = match tree_uri(&root) {
            Ok(u) => u,
            Err(r) => return r,
        };
        let doc = reference.clone();
        match saf_blocking(move || saf::open_read(&uri, &doc)).await {
            Ok(f) => tokio::fs::File::from_std(f),
            Err(r) => return r,
        }
    } else {
        let abs = match resolve_path_ref(&root, &reference) {
            Ok(p) => p,
            Err(r) => return r,
        };
        match tokio::fs::File::open(&abs).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return err(StatusCode::NOT_FOUND, "not_found", "file not found");
            }
            Err(e) => return err_internal(&e.to_string()),
        }
    };
    // Prefer the fd's own length when the provider reported size 0.
    let len = if entry.size > 0 {
        entry.size
    } else {
        file.metadata().await.map(|m| m.len()).unwrap_or(0)
    };
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    download_response(&state, file, len, &entry.name, &entry.mime, range).await
}

struct PumpError {
    status: StatusCode,
    code: &'static str,
    message: String,
    cancelled: bool,
}

impl PumpError {
    fn into_response(self) -> Response {
        err(self.status, self.code, &self.message)
    }
    fn transfer_status(&self) -> &'static str {
        if self.cancelled { "cancelled" } else { "failed" }
    }
}

/// Stream a request body into `out`, enforcing the size cap, the idle
/// timeout (`transfer_timeout_secs` without a chunk), and cancellation.
/// Polls in short slices so cancel is honoured even while the client
/// stalls. Caller owns cleanup of the partial destination.
async fn pump_upload(
    state: &SharedState,
    body: Body,
    out: &mut tokio::fs::File,
    transfer: &Transfer,
) -> Result<u64, PumpError> {
    let idle_limit = Duration::from_secs(state.config.transfer_timeout_secs);
    let mut stream = body.into_data_stream();
    let mut written: u64 = 0;
    let mut last_chunk = Instant::now();
    loop {
        if transfer.is_cancelled() {
            return Err(PumpError {
                status: StatusCode::BAD_REQUEST,
                code: "transfer_cancelled",
                message: "transfer cancelled".into(),
                cancelled: true,
            });
        }
        let next = tokio::time::timeout(Duration::from_millis(250), stream.next()).await;
        let chunk = match next {
            Err(_) => {
                if last_chunk.elapsed() > idle_limit {
                    return Err(PumpError {
                        status: StatusCode::REQUEST_TIMEOUT,
                        code: "transfer_timeout",
                        message: "upload stalled and was aborted (not resumable)".into(),
                        cancelled: false,
                    });
                }
                continue;
            }
            Ok(None) => break,
            Ok(Some(Err(_))) => {
                return Err(PumpError {
                    status: StatusCode::BAD_REQUEST,
                    code: "upload_interrupted",
                    message: "upload interrupted".into(),
                    cancelled: false,
                });
            }
            Ok(Some(Ok(c))) => c,
        };
        last_chunk = Instant::now();
        written += chunk.len() as u64;
        if written > state.config.max_upload_bytes {
            return Err(PumpError {
                status: StatusCode::PAYLOAD_TOO_LARGE,
                code: "payload_too_large",
                message: "upload exceeds size limit".into(),
                cancelled: false,
            });
        }
        if out.write_all(&chunk).await.is_err() {
            return Err(PumpError {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                code: "write_failed",
                message: "write failed (storage full?)".into(),
                cancelled: false,
            });
        }
        transfer.add_bytes(chunk.len() as u64);
    }
    if out.flush().await.is_err() {
        return Err(PumpError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "write_failed",
            message: "flush failed".into(),
            cancelled: false,
        });
    }
    Ok(written)
}

/// Destination being written by an upload or a streaming copy.
///
/// Path roots: bytes land in `<name>.part` (create-new, so a leftover or
/// concurrent `.part` is a 409, never silently truncated) and are renamed
/// to the final name only on success.
/// SAF roots: providers may rename documents and have no reliable `.part`
/// semantics, so the final document is created up front (after a
/// name-conflict check against the parent listing), written through its
/// fd, and deleted again if the transfer fails or is cancelled.
enum DestKind {
    Path { part: PathBuf, dest: PathBuf },
    Saf { tree_uri: String, doc_id: String },
}

struct Dest {
    file: tokio::fs::File,
    kind: DestKind,
    /// Ref of the finished entry (relative path or documentId).
    reference: String,
    name: String,
}

async fn create_dest(
    state: &SharedState,
    root: &SharedRoot,
    parent_ref: &str,
    name: &str,
) -> Result<Dest, Response> {
    if root.is_saf() {
        // Anti-overwrite: SAF createDocument may auto-rename instead of
        // failing, so check the parent listing first.
        let siblings = list_entries(state, root, parent_ref).await?;
        check_no_conflict(siblings.iter().any(|e| e.name == name)).map_err(|code| {
            err(StatusCode::CONFLICT, code, "destination already exists; not overwriting")
        })?;
        let uri = tree_uri(root)?;
        let parent = parent_ref.to_string();
        let mime = mime_for_name(name).to_string();
        let wanted = name.to_string();
        let uri2 = uri.clone();
        let (doc_id, actual_name) = saf_blocking(move || {
            saf::create_document(&uri2, &parent, &mime, &wanted)
        })
        .await?;
        let uri3 = uri.clone();
        let doc2 = doc_id.clone();
        let file = match saf_blocking(move || saf::open_write(&uri3, &doc2, true)).await {
            Ok(f) => tokio::fs::File::from_std(f),
            Err(r) => {
                // Do not leave an empty document behind.
                let uri4 = uri.clone();
                let doc3 = doc_id.clone();
                let _ = saf_blocking(move || saf::delete_document(&uri4, &doc3)).await;
                return Err(r);
            }
        };
        Ok(Dest {
            file,
            kind: DestKind::Saf { tree_uri: uri, doc_id: doc_id.clone() },
            reference: doc_id,
            name: actual_name,
        })
    } else {
        let dir = resolve_path_ref(root, parent_ref)?;
        if !dir.is_dir() {
            return Err(err(StatusCode::BAD_REQUEST, "not_a_directory", "target is not a directory"));
        }
        let dest = dir.join(name);
        check_no_conflict(dest.exists()).map_err(|code| {
            err(StatusCode::CONFLICT, code, "destination already exists; not overwriting")
        })?;
        let part = dir.join(format!("{name}.part"));
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .await
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    err(
                        StatusCode::CONFLICT,
                        "conflict",
                        "an upload of this name is already in progress or left a .part file",
                    )
                } else {
                    err_internal(&e.to_string())
                }
            })?;
        let reference = if parent_ref.is_empty() {
            name.to_string()
        } else {
            format!("{parent_ref}/{name}")
        };
        Ok(Dest { file, kind: DestKind::Path { part, dest }, reference, name: name.to_string() })
    }
}

impl Dest {
    /// Finish successfully; returns `(name, reference)`.
    async fn finish(mut self) -> Result<(String, String), Response> {
        let _ = self.file.flush().await;
        drop(self.file);
        match &self.kind {
            DestKind::Path { part, dest } => {
                // Re-check: never overwrite something that appeared
                // while we were streaming.
                if dest.exists() {
                    let _ = tokio::fs::remove_file(part).await;
                    return Err(err(
                        StatusCode::CONFLICT,
                        "conflict",
                        "destination appeared during upload; not overwriting",
                    ));
                }
                tokio::fs::rename(part, dest)
                    .await
                    .map_err(|e| err_internal(&e.to_string()))?;
            }
            DestKind::Saf { .. } => {}
        }
        Ok((self.name.clone(), self.reference.clone()))
    }

    /// Abort: remove the `.part` file or delete the SAF document, and
    /// release the fd either way.
    async fn abort(self) {
        drop(self.file);
        match self.kind {
            DestKind::Path { part, .. } => {
                let _ = tokio::fs::remove_file(&part).await;
            }
            DestKind::Saf { tree_uri, doc_id } => {
                let _ = saf_blocking(move || saf::delete_document(&tree_uri, &doc_id)).await;
            }
        }
    }
}

async fn upload_v1(State(state): State<SharedState>, uri: Uri, req: Request) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let q = query_map(&uri);
    let parent_id = match q.get("parent_id").filter(|s| !s.is_empty()) {
        Some(v) => v.clone(),
        None => {
            return err(StatusCode::BAD_REQUEST, "invalid_query", "parent_id is required");
        }
    };
    let name = match q.get("name") {
        Some(v) => v.clone(),
        None => return err(StatusCode::BAD_REQUEST, "invalid_query", "name is required"),
    };
    if validate_name(&name).is_err() {
        return err(StatusCode::BAD_REQUEST, "invalid_name", "invalid file name");
    }
    let (root, parent_ref) = match resolve_id(&state, &parent_id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = writable_guard(&state, &root) {
        return r;
    }
    // Parent must be a directory.
    match stat_entry(&state, &root, &parent_ref).await {
        Ok(e) if e.is_dir => {}
        Ok(_) => return err(StatusCode::BAD_REQUEST, "not_a_directory", "parent is not a directory"),
        Err(r) => return r,
    }
    let total = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    if total > state.config.max_upload_bytes {
        return err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "upload exceeds size limit",
        );
    }
    let (transfer, _permit) = match state.transfers.try_begin("upload", &name, total) {
        Ok(v) => v,
        Err(()) => return transfer_limit_err(),
    };
    let mut dest = match create_dest(&state, &root, &parent_ref, &name).await {
        Ok(d) => d,
        Err(r) => {
            transfer.finish("failed");
            return r;
        }
    };
    match pump_upload(&state, req.into_body(), &mut dest.file, &transfer).await {
        Ok(written) => match dest.finish().await {
            Ok((final_name, reference)) => {
                transfer.set_total(written);
                transfer.finish("completed");
                state.log("info", "files", format!("upload {final_name} ({written} bytes)"));
                let entry = stat_entry(&state, &root, &reference).await.ok();
                (
                    StatusCode::CREATED,
                    Json(json!({ "ok": true, "name": final_name, "bytes": written, "entry": entry })),
                )
                    .into_response()
            }
            Err(r) => {
                transfer.finish("failed");
                r
            }
        },
        Err(e) => {
            transfer.finish(e.transfer_status());
            dest.abort().await;
            state.log("warn", "files", format!("upload {name} aborted: {}", e.message));
            e.into_response()
        }
    }
}

// ---------- mutations: directories / rename / move / copy / delete ----------

#[derive(Deserialize)]
struct DirectoryBody {
    parent_id: String,
    name: String,
}

async fn create_directory(State(state): State<SharedState>, req: Request) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let body: DirectoryBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if validate_name(&body.name).is_err() {
        return err(StatusCode::BAD_REQUEST, "invalid_name", "invalid name");
    }
    let (root, parent_ref) = match resolve_id(&state, &body.parent_id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = writable_guard(&state, &root) {
        return r;
    }
    match stat_entry(&state, &root, &parent_ref).await {
        Ok(e) if e.is_dir => {}
        Ok(_) => return err(StatusCode::BAD_REQUEST, "not_a_directory", "parent is not a directory"),
        Err(r) => return r,
    }
    let reference = if root.is_saf() {
        let siblings = match list_entries(&state, &root, &parent_ref).await {
            Ok(v) => v,
            Err(r) => return r,
        };
        if siblings.iter().any(|e| e.name == body.name) {
            return err(StatusCode::CONFLICT, "conflict", "destination already exists; not overwriting");
        }
        let uri = match tree_uri(&root) {
            Ok(u) => u,
            Err(r) => return r,
        };
        let parent = parent_ref.clone();
        let name = body.name.clone();
        match saf_blocking(move || {
            saf::create_document(&uri, &parent, SAF_DIR_MIME, &name)
        })
        .await
        {
            Ok((doc_id, _)) => doc_id,
            Err(r) => return r,
        }
    } else {
        let dir = match resolve_path_ref(&root, &parent_ref) {
            Ok(p) => p,
            Err(r) => return r,
        };
        let dest = dir.join(&body.name);
        if dest.exists() {
            return err(StatusCode::CONFLICT, "conflict", "destination already exists; not overwriting");
        }
        if let Err(e) = tokio::fs::create_dir(&dest).await {
            return err_internal(&e.to_string());
        }
        if parent_ref.is_empty() {
            body.name.clone()
        } else {
            format!("{parent_ref}/{}", body.name)
        }
    };
    state.log("info", "files", format!("mkdir {}", body.name));
    let entry = stat_entry(&state, &root, &reference).await.ok();
    (StatusCode::CREATED, Json(json!({ "ok": true, "entry": entry }))).into_response()
}

#[derive(Deserialize)]
struct PatchBody {
    action: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    target_parent_id: Option<String>,
}

async fn file_patch(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let body: PatchBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let (root, reference) = match resolve_id(&state, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if reference.is_empty() {
        return err(StatusCode::FORBIDDEN, "forbidden", "cannot modify a shared root itself");
    }
    let source = match stat_entry(&state, &root, &reference).await {
        Ok(e) => e,
        Err(r) => return r,
    };
    match body.action.as_str() {
        "rename" => {
            let name = match body.name {
                Some(n) => n,
                None => return err(StatusCode::BAD_REQUEST, "invalid_query", "name is required for rename"),
            };
            if validate_name(&name).is_err() {
                return err(StatusCode::BAD_REQUEST, "invalid_name", "invalid name");
            }
            if let Err(r) = writable_guard(&state, &root) {
                return r;
            }
            rename_entry(&state, &root, &reference, &source, &name).await
        }
        "move" | "copy" => {
            let is_move = body.action == "move";
            let target_id = match body.target_parent_id {
                Some(v) => v,
                None => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_query",
                        "target_parent_id is required",
                    )
                }
            };
            let (target_root, target_ref) = match resolve_id(&state, &target_id) {
                Ok(v) => v,
                Err(r) => return r,
            };
            if let Err(r) = writable_guard(&state, &target_root) {
                return r;
            }
            if is_move {
                if let Err(r) = writable_guard(&state, &root) {
                    return r;
                }
            }
            match stat_entry(&state, &target_root, &target_ref).await {
                Ok(e) if e.is_dir => {}
                Ok(_) => {
                    return err(StatusCode::BAD_REQUEST, "not_a_directory", "target is not a directory")
                }
                Err(r) => return r,
            }
            move_or_copy(
                &state,
                &root,
                &reference,
                &source,
                &target_root,
                &target_ref,
                is_move,
            )
            .await
        }
        _ => err(
            StatusCode::BAD_REQUEST,
            "invalid_query",
            "action must be rename|move|copy",
        ),
    }
}

async fn rename_entry(
    state: &SharedState,
    root: &SharedRoot,
    reference: &str,
    source: &Entry,
    name: &str,
) -> Response {
    if name == source.name {
        return Json(json!({ "ok": true, "entry": source })).into_response();
    }
    let new_ref = if root.is_saf() {
        // Note: the parent documentId is not part of the opaque id, so a
        // pre-flight conflict check against siblings is impossible here;
        // the provider either renames, auto-renames, or errors, and its
        // returned doc_id is authoritative.
        let uri = match tree_uri(root) {
            Ok(u) => u,
            Err(r) => return r,
        };
        let doc = reference.to_string();
        let wanted = name.to_string();
        match saf_blocking(move || saf::rename_document(&uri, &doc, &wanted)).await {
            Ok(doc_id) => doc_id,
            Err(r) => return r,
        }
    } else {
        let abs = match resolve_path_ref(root, reference) {
            Ok(p) => p,
            Err(r) => return r,
        };
        let parent = abs.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let dest = parent.join(name);
        if dest.exists() {
            return err(StatusCode::CONFLICT, "conflict", "destination already exists; not overwriting");
        }
        if let Err(e) = tokio::fs::rename(&abs, &dest).await {
            return err_internal(&e.to_string());
        }
        match reference.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/{name}"),
            None => name.to_string(),
        }
    };
    state.log("info", "files", format!("rename {} -> {name}", source.name));
    let entry = stat_entry(state, root, &new_ref).await.ok();
    Json(json!({ "ok": true, "entry": entry })).into_response()
}

/// Open a source file for streaming copy (path file or SAF fd).
async fn open_source(
    root: &SharedRoot,
    reference: &str,
) -> Result<tokio::fs::File, Response> {
    if root.is_saf() {
        let uri = tree_uri(root)?;
        let doc = reference.to_string();
        let f = saf_blocking(move || saf::open_read(&uri, &doc)).await?;
        Ok(tokio::fs::File::from_std(f))
    } else {
        let abs = resolve_path_ref(root, reference)?;
        tokio::fs::File::open(&abs)
            .await
            .map_err(|e| err_internal(&e.to_string()))
    }
}

/// Stream-copy one file into a destination root. Returns the new entry
/// reference in the target root. Tracked as a transfer; cancellation
/// aborts and removes the partial destination.
async fn stream_copy_file(
    state: &SharedState,
    source_root: &SharedRoot,
    source_ref: &str,
    source: &Entry,
    target_root: &SharedRoot,
    target_ref: &str,
    kind: &str,
) -> Result<String, Response> {
    let (transfer, _permit) = state
        .transfers
        .try_begin(kind, &source.name, source.size)
        .map_err(|_| transfer_limit_err())?;
    let result = async {
        let mut reader = open_source(source_root, source_ref).await?;
        let mut dest = create_dest(state, target_root, target_ref, &source.name).await?;
        let mut buf = vec![0u8; state.config.perf.effective_transfer_buffer_bytes()];
        let mut written: u64 = 0;
        loop {
            if transfer.is_cancelled() {
                dest.abort().await;
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "transfer_cancelled",
                    "transfer cancelled",
                ));
            }
            let n = match reader.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    dest.abort().await;
                    return Err(err_internal(&format!("read failed: {e}")));
                }
            };
            if dest.file.write_all(&buf[..n]).await.is_err() {
                dest.abort().await;
                return Err(err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "write_failed",
                    "write failed (storage full?)",
                ));
            }
            written += n as u64;
            transfer.add_bytes(n as u64);
        }
        let (_name, reference) = dest.finish().await?;
        transfer.set_total(written);
        Ok(reference)
    }
    .await;
    match &result {
        Ok(_) => transfer.finish("completed"),
        Err(_) if transfer.is_cancelled() => transfer.finish("cancelled"),
        Err(_) => transfer.finish("failed"),
    }
    result
}

struct CopyBudget {
    entries: usize,
}

/// Recursive directory copy, path root -> path root only. Bounded by
/// entry count and depth; symlinks are skipped, never followed.
/// Files are streamed in 64 KiB chunks and counted on the transfer.
fn copy_dir_recursive<'a>(
    src: PathBuf,
    dest: PathBuf,
    depth: usize,
    budget: &'a mut CopyBudget,
    transfer: &'a Transfer,
    buf: &'a mut Vec<u8>,
) -> Pin<Box<dyn std::future::Future<Output = Result<(), Response>> + Send + 'a>> {
    Box::pin(async move {
        if depth > MAX_COPY_DEPTH {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "unsupported",
                "directory nesting too deep to copy",
            ));
        }
        tokio::fs::create_dir(&dest)
            .await
            .map_err(|e| err_internal(&e.to_string()))?;
        let mut read = tokio::fs::read_dir(&src)
            .await
            .map_err(|e| err_internal(&e.to_string()))?;
        while let Some(item) = read.next_entry().await.map_err(|e| err_internal(&e.to_string()))? {
            budget.entries += 1;
            if budget.entries > MAX_COPY_ENTRIES {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "unsupported",
                    "directory has too many entries to copy",
                ));
            }
            if transfer.is_cancelled() {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "transfer_cancelled",
                    "transfer cancelled",
                ));
            }
            let file_type = item.file_type().await.map_err(|e| err_internal(&e.to_string()))?;
            if file_type.is_symlink() {
                continue;
            }
            let target = dest.join(item.file_name());
            if file_type.is_dir() {
                copy_dir_recursive(item.path(), target, depth + 1, budget, transfer, buf).await?;
            } else if file_type.is_file() {
                let mut reader = tokio::fs::File::open(item.path())
                    .await
                    .map_err(|e| err_internal(&e.to_string()))?;
                let mut writer = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                    .await
                    .map_err(|e| err_internal(&e.to_string()))?;
                // One buffer reused for every file in the tree
                // (previously allocated per file).
                loop {
                    if transfer.is_cancelled() {
                        return Err(err(
                            StatusCode::BAD_REQUEST,
                            "transfer_cancelled",
                            "transfer cancelled",
                        ));
                    }
                    let n = reader.read(buf.as_mut_slice()).await.map_err(|e| err_internal(&e.to_string()))?;
                    if n == 0 {
                        break;
                    }
                    writer
                        .write_all(&buf[..n])
                        .await
                        .map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "write_failed", "write failed (storage full?)"))?;
                    transfer.add_bytes(n as u64);
                }
            }
        }
        Ok(())
    })
}

async fn delete_entry_inner(
    root: &SharedRoot,
    reference: &str,
    is_dir: bool,
) -> Result<(), Response> {
    if root.is_saf() {
        let uri = tree_uri(root)?;
        let doc = reference.to_string();
        saf_blocking(move || saf::delete_document(&uri, &doc)).await
    } else {
        let abs = resolve_path_ref(root, reference)?;
        let result = if is_dir {
            tokio::fs::remove_dir_all(&abs).await
        } else {
            tokio::fs::remove_file(&abs).await
        };
        result.map_err(|e| err_internal(&e.to_string()))
    }
}

#[allow(clippy::too_many_arguments)]
async fn move_or_copy(
    state: &SharedState,
    root: &SharedRoot,
    reference: &str,
    source: &Entry,
    target_root: &SharedRoot,
    target_ref: &str,
    is_move: bool,
) -> Response {
    let kind = if is_move { "move" } else { "copy" };
    // Anti-overwrite in the target, for every root combination.
    match list_entries(state, target_root, target_ref).await {
        Ok(siblings) => {
            if siblings.iter().any(|e| e.name == source.name) {
                return err(
                    StatusCode::CONFLICT,
                    "conflict",
                    "destination already exists; not overwriting",
                );
            }
        }
        Err(r) => return r,
    }
    // A directory cannot be moved/copied into itself (path roots).
    if source.is_dir && !root.is_saf() && root.id == target_root.id {
        if target_ref == reference || target_ref.starts_with(&format!("{reference}/")) {
            return err(
                StatusCode::BAD_REQUEST,
                "invalid_operation",
                "cannot move or copy a directory into itself",
            );
        }
    }

    let dest_ref: String = if !root.is_saf() && !target_root.is_saf() {
        // path -> path
        let src_abs = match resolve_path_ref(root, reference) {
            Ok(p) => p,
            Err(r) => return r,
        };
        let target_dir = match resolve_path_ref(target_root, target_ref) {
            Ok(p) => p,
            Err(r) => return r,
        };
        let dest_abs = target_dir.join(&source.name);
        let new_ref = if target_ref.is_empty() {
            source.name.clone()
        } else {
            format!("{target_ref}/{}", source.name)
        };
        if is_move {
            match tokio::fs::rename(&src_abs, &dest_abs).await {
                Ok(()) => new_ref,
                Err(e) if e.raw_os_error() == Some(18) => {
                    // EXDEV: different filesystems, fall back to copy+delete.
                    let copied = if source.is_dir {
                        copy_dir_tracked(state, src_abs.clone(), dest_abs.clone(), kind, source).await
                    } else {
                        stream_copy_file(state, root, reference, source, target_root, target_ref, kind)
                            .await
                            .map(|_| ())
                    };
                    match copied {
                        Ok(()) => {
                            if let Err(r) = delete_entry_inner(root, reference, source.is_dir).await {
                                return r;
                            }
                            new_ref
                        }
                        Err(r) => return r,
                    }
                }
                Err(e) => return err_internal(&e.to_string()),
            }
        } else if source.is_dir {
            match copy_dir_tracked(state, src_abs, dest_abs, kind, source).await {
                Ok(()) => new_ref,
                Err(r) => return r,
            }
        } else {
            match stream_copy_file(state, root, reference, source, target_root, target_ref, kind).await {
                Ok(r) => r,
                Err(r) => return r,
            }
        }
    } else if root.is_saf() && target_root.is_saf() && root.id == target_root.id {
        // Same SAF tree: let the provider do it natively.
        let uri = match tree_uri(root) {
            Ok(u) => u,
            Err(r) => return r,
        };
        let doc = reference.to_string();
        let to_parent = target_ref.to_string();
        let result = if is_move {
            // fromParentDocId is unknown (opaque id holds only the
            // documentId); "" asks Kotlin to resolve it / use tree root.
            saf_blocking(move || saf::move_document(&uri, &doc, "", &to_parent)).await
        } else {
            saf_blocking(move || saf::copy_document(&uri, &doc, &to_parent)).await
        };
        match result {
            Ok(Some(doc_id)) => doc_id,
            Ok(None) => {
                // Provider did not report the new doc_id; find it by name.
                match list_entries(state, target_root, target_ref).await {
                    Ok(siblings) => match siblings.iter().find(|e| e.name == source.name) {
                        Some(e) => decode_file_id(&e.id).map(|(_, r)| r).unwrap_or_default(),
                        None => String::new(),
                    },
                    Err(_) => String::new(),
                }
            }
            Err(r) => return r,
        }
    } else {
        // Cross-kind or cross-tree: stream files through fds.
        if source.is_dir {
            return err(
                StatusCode::BAD_REQUEST,
                "unsupported",
                "directory copy/move is only supported between path roots",
            );
        }
        let new_ref = match stream_copy_file(state, root, reference, source, target_root, target_ref, kind).await {
            Ok(r) => r,
            Err(r) => return r,
        };
        if is_move {
            if let Err(r) = delete_entry_inner(root, reference, false).await {
                return r;
            }
        }
        new_ref
    };

    state.log("info", "files", format!("{kind} {} -> {}", source.name, target_root.name));
    let entry = if dest_ref.is_empty() {
        None
    } else {
        stat_entry(state, target_root, &dest_ref).await.ok()
    };
    Json(json!({ "ok": true, "entry": entry })).into_response()
}

async fn copy_dir_tracked(
    state: &SharedState,
    src: PathBuf,
    dest: PathBuf,
    kind: &str,
    source: &Entry,
) -> Result<(), Response> {
    let (transfer, _permit) = state
        .transfers
        .try_begin(kind, &source.name, 0)
        .map_err(|_| transfer_limit_err())?;
    let mut budget = CopyBudget { entries: 0 };
    let mut buf = vec![0u8; state.config.perf.effective_transfer_buffer_bytes()];
    let result = copy_dir_recursive(src, dest.clone(), 0, &mut budget, &transfer, &mut buf).await;
    match &result {
        Ok(()) => transfer.finish("completed"),
        Err(_) => {
            transfer.finish(if transfer.is_cancelled() { "cancelled" } else { "failed" });
            // Best-effort cleanup of the partial copy.
            let _ = tokio::fs::remove_dir_all(&dest).await;
        }
    }
    result
}

async fn file_delete(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let (root, reference) = match resolve_id(&state, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if reference.is_empty() {
        return err(StatusCode::FORBIDDEN, "forbidden", "cannot delete a shared root");
    }
    if let Err(r) = writable_guard(&state, &root) {
        return r;
    }
    let entry = match stat_entry(&state, &root, &reference).await {
        Ok(e) => e,
        Err(r) => return r,
    };
    match delete_entry_inner(&root, &reference, entry.is_dir).await {
        Ok(()) => {
            state.log("info", "files", format!("delete {}", entry.name));
            Json(json!({ "ok": true })).into_response()
        }
        Err(r) => r,
    }
}

// ---------- legacy Phase 1 endpoints ----------
// Paths and success shapes preserved; errors now use the v1 envelope,
// cookie mutations require CSRF, and transfers are tracked centrally.

fn resolve_legacy(state: &SharedState, path: &str) -> Result<PathBuf, Response> {
    if state.config.root_dir.as_os_str().is_empty() {
        return Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "root_unavailable",
            "legacy root_dir is not configured",
        ));
    }
    resolve_in_root(&state.config.root_dir, path).map_err(|e| file_err(&e))
}

fn legacy_read_only_guard(state: &SharedState) -> Result<(), Response> {
    if state.config.read_only {
        Err(err(StatusCode::FORBIDDEN, "read_only", "server is read-only"))
    } else {
        Ok(())
    }
}

async fn files_list_legacy(State(state): State<SharedState>, uri: Uri) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let q = query_map(&uri);
    let path = q.get("path").cloned().unwrap_or_default();
    let dir = match resolve_legacy(&state, &path) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !dir.is_dir() {
        return err(StatusCode::BAD_REQUEST, "not_a_directory", "not a directory");
    }
    match list_dir(&dir) {
        Ok(entries) => Json(json!({ "path": path, "entries": entries })).into_response(),
        Err(e) => err_internal(&e.to_string()),
    }
}

async fn download_legacy(
    State(state): State<SharedState>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    let q = query_map(&uri);
    let path = q.get("path").cloned().unwrap_or_default();
    let abs = match resolve_legacy(&state, &path) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let meta = match tokio::fs::metadata(&abs).await {
        Ok(m) if m.is_file() => m,
        _ => return err(StatusCode::NOT_FOUND, "not_found", "file not found"),
    };
    let file = match tokio::fs::File::open(&abs).await {
        Ok(f) => f,
        Err(e) => return err_internal(&e.to_string()),
    };
    let filename = abs
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    download_response(&state, file, meta.len(), &filename, mime_for(&abs), range).await
}

/// Legacy upload keeps Phase 1 semantics: on name collision the file is
/// kept under a `name (1).ext` suffix instead of failing (v1 is strict
/// anti-overwrite). Still `.part`-based, tracked, timed-out, cancellable.
async fn upload_legacy(State(state): State<SharedState>, uri: Uri, req: Request) -> Response {
    if let Err(r) = file_server_guard(&state) {
        return r;
    }
    if let Err(r) = legacy_read_only_guard(&state) {
        return r;
    }
    let q = query_map(&uri);
    let path = q.get("path").cloned().unwrap_or_default();
    let name = match q.get("name") {
        Some(n) => n.clone(),
        None => return err(StatusCode::BAD_REQUEST, "invalid_query", "name is required"),
    };
    if validate_name(&name).is_err() {
        return err(StatusCode::BAD_REQUEST, "invalid_name", "invalid file name");
    }
    let dir = match resolve_legacy(&state, &path) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !dir.is_dir() {
        return err(StatusCode::BAD_REQUEST, "not_a_directory", "target is not a directory");
    }
    let total = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let (transfer, _permit) = match state.transfers.try_begin("upload", &name, total) {
        Ok(v) => v,
        Err(()) => return transfer_limit_err(),
    };
    // Unique .part so concurrent same-name uploads do not clobber.
    let mut part = dir.join(format!("{name}.part"));
    let mut out = loop {
        match tokio::fs::OpenOptions::new().write(true).create_new(true).open(&part).await {
            Ok(f) => break f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let suffix = crate::auth::new_session_token()[..8].to_string();
                part = dir.join(format!("{name}.{suffix}.part"));
            }
            Err(e) => {
                transfer.finish("failed");
                return err_internal(&e.to_string());
            }
        }
    };
    match pump_upload(&state, req.into_body(), &mut out, &transfer).await {
        Ok(written) => {
            drop(out);
            let dest = dir.join(&name);
            let final_dest = if dest.exists() {
                let stem = name.rsplit_once('.').map(|(s, _)| s.to_string()).unwrap_or_else(|| name.clone());
                let ext = name.rsplit_once('.').map(|(_, e)| format!(".{e}")).unwrap_or_default();
                let mut i = 1;
                loop {
                    let cand = dir.join(format!("{stem} ({i}){ext}"));
                    if !cand.exists() {
                        break cand;
                    }
                    i += 1;
                }
            } else {
                dest
            };
            match tokio::fs::rename(&part, &final_dest).await {
                Ok(()) => {
                    transfer.set_total(written);
                    transfer.finish("completed");
                    let final_name = final_dest.file_name().unwrap().to_string_lossy().to_string();
                    state.log("info", "files", format!("upload {final_name} ({written} bytes)"));
                    Json(json!({ "ok": true, "name": final_name, "bytes": written })).into_response()
                }
                Err(e) => {
                    transfer.finish("failed");
                    let _ = tokio::fs::remove_file(&part).await;
                    err_internal(&e.to_string())
                }
            }
        }
        Err(e) => {
            transfer.finish(e.transfer_status());
            drop(out);
            let _ = tokio::fs::remove_file(&part).await;
            e.into_response()
        }
    }
}

#[derive(Deserialize)]
struct MkdirBody {
    #[serde(default)]
    path: String,
    name: String,
}

async fn mkdir_legacy(State(state): State<SharedState>, req: Request) -> Response {
    if let Err(r) = legacy_read_only_guard(&state) {
        return r;
    }
    let body: MkdirBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if validate_name(&body.name).is_err() {
        return err(StatusCode::BAD_REQUEST, "invalid_name", "invalid name");
    }
    let dir = match resolve_legacy(&state, &body.path) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let dest = dir.join(&body.name);
    if dest.exists() {
        return err(StatusCode::CONFLICT, "conflict", "destination already exists; not overwriting");
    }
    match tokio::fs::create_dir(&dest).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => err_internal(&e.to_string()),
    }
}

#[derive(Deserialize)]
struct RenameBody {
    from: String,
    to: String,
}

async fn rename_legacy(State(state): State<SharedState>, req: Request) -> Response {
    if let Err(r) = legacy_read_only_guard(&state) {
        return r;
    }
    let body: RenameBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let from = match resolve_legacy(&state, &body.from) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let to = match resolve_legacy(&state, &body.to) {
        Ok(p) => p,
        Err(r) => return r,
    };
    // Phase 6 audit: "." / "./" resolve to the root itself; renaming
    // the shared root (or onto it) must be refused like v1 does.
    if let Ok(root_canon) = state.config.root_dir.canonicalize() {
        if from == root_canon || to == root_canon {
            return err(StatusCode::FORBIDDEN, "forbidden", "cannot rename the shared root");
        }
    }
    if !from.exists() {
        return err(StatusCode::NOT_FOUND, "not_found", "source not found");
    }
    if to.exists() {
        return err(StatusCode::CONFLICT, "conflict", "destination already exists; not overwriting");
    }
    match tokio::fs::rename(&from, &to).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => err_internal(&e.to_string()),
    }
}

#[derive(Deserialize)]
struct DeleteBody {
    path: String,
}

async fn delete_legacy(State(state): State<SharedState>, req: Request) -> Response {
    if let Err(r) = legacy_read_only_guard(&state) {
        return r;
    }
    let body: DeleteBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if body.path.trim_matches('/').is_empty() {
        return err(StatusCode::FORBIDDEN, "forbidden", "cannot delete the shared root");
    }
    let path = match resolve_legacy(&state, &body.path) {
        Ok(p) => p,
        Err(r) => return r,
    };
    // Phase 6 audit: the empty-path check above missed "." / "./",
    // which resolve to the root itself — remove_dir_all(root) must
    // never be reachable.
    if let Ok(root_canon) = state.config.root_dir.canonicalize() {
        if path == root_canon {
            return err(StatusCode::FORBIDDEN, "forbidden", "cannot delete the shared root");
        }
    }
    if !path.exists() {
        return err(StatusCode::NOT_FOUND, "not_found", "not found");
    }
    let result = if path.is_dir() {
        tokio::fs::remove_dir_all(&path).await
    } else {
        tokio::fs::remove_file(&path).await
    };
    match result {
        Ok(()) => {
            state.log("info", "files", format!("delete {}", body.path));
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => err_internal(&e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parsing_and_percent_decode() {
        let uri: Uri = "/api/v1/files?parent_id=abc%3D&name=foto%20liburan+%281%29.jpg&q=a%26b"
            .parse()
            .unwrap();
        let q = query_map(&uri);
        assert_eq!(q["parent_id"], "abc=");
        assert_eq!(q["name"], "foto liburan (1).jpg");
        assert_eq!(q["q"], "a&b");
        assert_eq!(percent_decode("%zz%2"), "%zz%2", "malformed escapes stay literal");
    }

    #[test]
    fn mutation_methods() {
        assert!(is_mutation(&Method::POST));
        assert!(is_mutation(&Method::PATCH));
        assert!(is_mutation(&Method::DELETE));
        assert!(!is_mutation(&Method::GET));
        assert!(!is_mutation(&Method::HEAD));
    }
}
