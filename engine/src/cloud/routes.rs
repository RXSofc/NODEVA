//! HTTP surface for Personal Cloud. All routes require auth (cookie
//! mutations also CSRF, via the shared middleware) and are gated by
//! both the `api` and `cloud` services in api.rs — disabled/stopped
//! cloud answers 503 `service_disabled`/`service_stopped`.
//! Sensitive mutations (start, resolve, delete pair) accept replay
//! headers `X-Nodeva-Nonce` + `X-Nodeva-Timestamp`; when sent they
//! are enforced (fresh window, single use), and required outright
//! when `cloud.require_nonce` is set in config.

use super::backend::CloudError;
use super::manager::SyncOptions;
use super::protocol::{ResolveBody, StartSyncBody};
use super::SyncPair;
use crate::api::{err, query_map, read_json};
use crate::state::SharedState;
use axum::{
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde_json::{json, Value};

fn cloud_err(e: &CloudError) -> Response {
    let status = match e.code.as_str() {
        "not_found" => StatusCode::NOT_FOUND,
        "conflict" | "pair_disabled" | "cloud_paused" => StatusCode::CONFLICT,
        "root_unavailable" | "cloud_state_corrupt" | "manifest_corrupt" | "truncated_scan" => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        "read_only" | "permission_denied" => StatusCode::FORBIDDEN,
        "insufficient_storage" => StatusCode::INSUFFICIENT_STORAGE,
        "nonce_reuse" | "stale_timestamp" | "invalid_nonce" | "nonce_required"
        | "nonce_cache_full" => StatusCode::BAD_REQUEST,
        "invalid_pair" | "invalid_resolution" | "invalid_name" => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    err(status, &e.code, &e.message)
}

fn nonce_check(state: &SharedState, headers: &HeaderMap) -> Result<(), Response> {
    let nonce = headers.get("x-nodeva-nonce").and_then(|v| v.to_str().ok());
    let timestamp = headers
        .get("x-nodeva-timestamp")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<i64>().ok());
    // A present-but-unparseable timestamp must not silently pass.
    if headers.contains_key("x-nodeva-timestamp") && timestamp.is_none() {
        return Err(err(StatusCode::BAD_REQUEST, "invalid_nonce", "X-Nodeva-Timestamp must be unix seconds"));
    }
    state.cloud.check_nonce(nonce, timestamp).map_err(|e| cloud_err(&e))
}

pub async fn cloud_status(State(state): State<SharedState>) -> Response {
    Json(state.cloud.status_json(state.services.is_running("cloud"))).into_response()
}

pub async fn cloud_pause(State(state): State<SharedState>) -> Response {
    match state.cloud.pause_all() {
        Ok(()) => Json(json!({ "ok": true, "paused": true })).into_response(),
        Err(e) => cloud_err(&e),
    }
}

pub async fn cloud_resume(State(state): State<SharedState>) -> Response {
    match state.cloud.resume() {
        Ok(()) => Json(json!({ "ok": true, "paused": false })).into_response(),
        Err(e) => cloud_err(&e),
    }
}

pub async fn pairs_list(State(state): State<SharedState>) -> Response {
    Json(json!({ "pairs": state.cloud.pairs() })).into_response()
}

pub async fn pair_create(State(state): State<SharedState>, req: Request) -> Response {
    let pair: SyncPair = match read_json(req).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    match state.cloud.create_pair(pair) {
        Ok(created) => (StatusCode::CREATED, Json(json!({ "pair": created }))).into_response(),
        Err(e) => cloud_err(&e),
    }
}

pub async fn pair_patch(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let patch: Value = match read_json(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(current) = state.cloud.pair(&id) else {
        return err(StatusCode::NOT_FOUND, "not_found", "sync pair not found");
    };
    // Merge patch over current; id/last_* are engine-owned.
    let mut merged = serde_json::to_value(&current).unwrap();
    if let (Value::Object(base), Value::Object(patch)) = (&mut merged, patch) {
        for (k, v) in patch {
            if k != "id" && k != "last_sync_at" && k != "last_status" {
                base.insert(k, v);
            }
        }
    } else {
        return err(StatusCode::BAD_REQUEST, "invalid_pair", "patch body must be a JSON object");
    }
    let updated: SyncPair = match serde_json::from_value(merged) {
        Ok(p) => p,
        Err(e) => {
            return err(StatusCode::BAD_REQUEST, "invalid_pair", &format!("invalid pair fields: {e}"))
        }
    };
    match state.cloud.replace_pair(updated) {
        Ok(pair) => Json(json!({ "pair": pair })).into_response(),
        Err(e) => cloud_err(&e),
    }
}

pub async fn pair_delete(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = nonce_check(&state, &headers) {
        return r;
    }
    match state.cloud.delete_pair(&id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => cloud_err(&e),
    }
}

pub async fn pair_start(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    if let Err(r) = nonce_check(&state, &headers) {
        return r;
    }
    // Body is optional for a plain manual start.
    let body: StartSyncBody = {
        // Phase 6: time-bounded body read, generic parse error.
        let bytes = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            axum::body::to_bytes(req.into_body(), 64 * 1024),
        )
        .await
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default();
        if bytes.is_empty() {
            StartSyncBody::default()
        } else {
            match serde_json::from_slice(&bytes) {
                Ok(b) => b,
                Err(_) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "invalid_json",
                        "malformed JSON body",
                    )
                }
            }
        }
    };
    if body.dry_run {
        let cloud = state.cloud.clone();
        let pair_id = id.clone();
        let plan = tokio::task::spawn_blocking(move || cloud.dry_run(&pair_id)).await;
        return match plan {
            Ok(Ok(plan)) => Json(json!({ "dry_run": true, "pair_id": id, "plan": plan })).into_response(),
            Ok(Err(e)) => cloud_err(&e),
            Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "sync task failed"),
        };
    }
    let run = match state.cloud.begin_run(&id) {
        Ok(r) => r,
        Err(e) => return cloud_err(&e),
    };
    let options = SyncOptions { confirm_deletions: body.confirm_deletions, ..Default::default() };
    let cloud = state.cloud.clone();
    if body.wait {
        let finished = tokio::task::spawn_blocking(move || cloud.execute_run(run, options)).await;
        return match finished {
            Ok(run_state) => Json(json!({ "ok": true, "run": run_state })).into_response(),
            Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "sync task failed"),
        };
    }
    let snapshot = run.state.lock().map(|s| s.clone()).ok();
    tokio::task::spawn_blocking(move || cloud.execute_run(run, options));
    (StatusCode::ACCEPTED, Json(json!({ "ok": true, "run": snapshot }))).into_response()
}

pub async fn pair_cancel(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    if state.cloud.pair(&id).is_none() {
        return err(StatusCode::NOT_FOUND, "not_found", "sync pair not found");
    }
    let cancelled = state.cloud.cancel_pair(&id);
    Json(json!({ "ok": true, "cancelled": cancelled })).into_response()
}

pub async fn pair_manifest(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let q = query_map(req.uri());
    let offset: usize = q.get("offset").and_then(|v| v.parse().ok()).unwrap_or(0);
    let limit: usize = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(200);
    match state.cloud.manifest_page(&id, offset, limit) {
        Ok((entries, total)) => {
            Json(json!({ "entries": entries, "total": total, "offset": offset, "limit": limit }))
                .into_response()
        }
        Err(e) => cloud_err(&e),
    }
}

pub async fn conflicts_list(State(state): State<SharedState>) -> Response {
    Json(json!({ "conflicts": state.cloud.conflicts() })).into_response()
}

pub async fn conflict_resolve(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    if let Err(r) = nonce_check(&state, &headers) {
        return r;
    }
    let body: ResolveBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let cloud = state.cloud.clone();
    let resolution = body.resolution.clone();
    let resolved =
        tokio::task::spawn_blocking(move || cloud.resolve_conflict(&id, &resolution)).await;
    match resolved {
        Ok(Ok(conflict)) => {
            Json(json!({ "ok": true, "resolved": conflict, "resolution": body.resolution }))
                .into_response()
        }
        Ok(Err(e)) => cloud_err(&e),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "resolve task failed"),
    }
}

pub async fn history_list(State(state): State<SharedState>) -> Response {
    Json(json!({ "history": state.cloud.history() })).into_response()
}
