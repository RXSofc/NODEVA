//! Media API: `GET /api/v1/media`, `GET /api/v1/media/{id}/stream`,
//! `GET /api/v1/media/{id}/thumbnail` (auth + api/media service gates
//! via middleware in api.rs).
//!
//! Query semantics for the list:
//! - `path` without `q`: browse that folder's direct children;
//! - `q`: recursive search (bounded) from `path` or the root(s);
//! - neither: recursive library view (bounded) — `sort=recent` is the
//!   "recently added" view over the same bounded scan;
//! - `root` selects one media root; `path` with multiple roots and no
//!   `root` is ambiguous and rejected. Empty `media_roots` = empty
//!   library (file roots are never exposed as media implicitly).

use super::library::{scan_root, sort_items, ScanQuery, TypeFilter};
use super::metadata::{classify, classify_mime_or_name, mime_for_media};
use super::streaming::stream_media;
use crate::api::{err, err_internal, query_map, saf_blocking};
use crate::config::SharedRoot;
use crate::files::{resolve_in_root, SAF_DIR_MIME};
use crate::ids::decode_file_id;
use crate::saf;
use crate::state::SharedState;
use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

pub async fn media_list(State(state): State<SharedState>, uri: Uri) -> Response {
    let q = query_map(&uri);
    let filter = match q.get("type").map(|s| s.as_str()) {
        None => TypeFilter::All,
        Some(t) => match TypeFilter::parse(t) {
            Some(f) => f,
            None => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_query",
                    "type must be audio|video|all",
                )
            }
        },
    };
    let sort = q.get("sort").map(|s| s.as_str()).unwrap_or("name");
    if !matches!(sort, "name" | "size" | "modified" | "recent") {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_query",
            "sort must be name|size|modified|recent",
        );
    }
    let offset: usize = match q.get("offset") {
        None => 0,
        Some(v) => match v.parse() {
            Ok(n) => n,
            Err(_) => {
                return err(StatusCode::BAD_REQUEST, "invalid_query", "offset must be a number")
            }
        },
    };
    let limit: usize = match q.get("limit") {
        None => 100,
        Some(v) => match v.parse::<usize>() {
            Ok(n) if n >= 1 => n.min(500),
            _ => return err(StatusCode::BAD_REQUEST, "invalid_query", "limit must be >= 1"),
        },
    };
    let path = q.get("path").cloned().unwrap_or_default();
    let search = q.get("q").filter(|s| !s.trim().is_empty()).cloned();
    let recursive = search.is_some() || path.trim_matches('/').is_empty();

    let roots = state.config.effective_media_roots();
    let selected: Vec<SharedRoot> = match q.get("root").filter(|s| !s.is_empty()) {
        Some(root_id) => match roots.iter().find(|r| &r.id == root_id) {
            Some(r) => vec![r.clone()],
            None => {
                return err(
                    StatusCode::NOT_FOUND,
                    "root_unavailable",
                    "media root no longer exists",
                )
            }
        },
        None => {
            if !path.trim_matches('/').is_empty() && roots.len() > 1 {
                return err(
                    StatusCode::BAD_REQUEST,
                    "invalid_query",
                    "root is required when browsing a path with multiple media roots",
                );
            }
            roots
        }
    };

    let mut items = Vec::new();
    let mut truncated = false;
    for root in &selected {
        let query = ScanQuery {
            path: &path,
            query: search.as_deref(),
            filter,
            recursive,
        };
        match scan_root(&state, root, &query).await {
            Ok(outcome) => {
                truncated |= outcome.truncated;
                items.extend(outcome.items);
            }
            Err(r) => {
                // One missing/revoked root must not hide the others when
                // listing all roots; a specifically requested root errors.
                if selected.len() == 1 {
                    return r;
                }
                state.log(
                    "warn",
                    "media",
                    format!("media root {} unavailable during list", root.id),
                );
                truncated = true;
            }
        }
    }
    sort_items(&mut items, sort);
    let total = items.len();
    let page: Vec<_> = items.into_iter().skip(offset).take(limit).collect();
    Json(json!({
        "items": page,
        "total": total,
        "offset": offset,
        "limit": limit,
        "truncated": truncated,
    }))
    .into_response()
}

/// Resolve a media id to (root, ref). Malformed id = 400 `invalid_id`;
/// unknown root (removed/revoked since the id was issued) = 404
/// `root_unavailable`. Ids are the same opaque shape as file ids.
fn resolve_media_id(state: &SharedState, id: &str) -> Result<(SharedRoot, String), Response> {
    let (root_id, reference) = decode_file_id(id)
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "invalid_id", "malformed media id"))?;
    let root = state.config.find_media_root(&root_id).ok_or_else(|| {
        err(StatusCode::NOT_FOUND, "root_unavailable", "media root no longer exists")
    })?;
    Ok((root, reference))
}

pub async fn media_stream(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (root, reference) = match resolve_media_id(&state, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    if reference.is_empty() {
        return err(StatusCode::BAD_REQUEST, "not_a_file", "cannot stream a root");
    }
    if root.is_saf() {
        let tree_uri = match &root.tree_uri {
            Some(u) => u.clone(),
            None => {
                return err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "root_unavailable",
                    "SAF media root has no tree_uri",
                )
            }
        };
        let uri = tree_uri.clone();
        let doc = reference.clone();
        let entry = match saf_blocking(move || saf::stat(&uri, &doc)).await {
            Ok(e) => e,
            Err(r) => return r,
        };
        if entry.mime == SAF_DIR_MIME {
            return err(StatusCode::BAD_REQUEST, "not_a_file", "cannot stream a directory");
        }
        if classify_mime_or_name(&entry.mime, &entry.name).is_none() {
            return err(StatusCode::NOT_FOUND, "not_found", "not a media file");
        }
        let uri = tree_uri;
        let doc = reference;
        let file = match saf_blocking(move || saf::open_read(&uri, &doc)).await {
            Ok(f) => tokio::fs::File::from_std(f),
            Err(r) => return r,
        };
        let len = if entry.size > 0 {
            entry.size
        } else {
            file.metadata().await.map(|m| m.len()).unwrap_or(0)
        };
        let mime = if entry.mime.is_empty() {
            mime_for_media(&entry.name).to_string()
        } else {
            entry.mime.clone()
        };
        state.log("info", "media", format!("stream {} ({len} bytes)", entry.name));
        return stream_media(file, len, &entry.name, &mime, &headers, state.config.perf.effective_transfer_buffer_bytes()).await;
    }
    // Path root.
    let name = reference.rsplit('/').next().unwrap_or(&reference).to_string();
    if classify(&name).is_none() {
        return err(StatusCode::NOT_FOUND, "not_found", "not a media file");
    }
    let base = match &root.path {
        Some(p) => p.clone(),
        None => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "root_unavailable",
                "media root has no path",
            )
        }
    };
    let abs = match resolve_in_root(&base, &reference) {
        Ok(p) => p,
        Err(e) => {
            let status = match e.code() {
                "path_traversal" => StatusCode::FORBIDDEN,
                "root_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::NOT_FOUND,
            };
            return err(status, e.code(), e.message());
        }
    };
    // Refuse symlink entries, consistent with the file server.
    let candidate = base.join(reference.trim_start_matches('/'));
    if let Ok(meta) = std::fs::symlink_metadata(&candidate) {
        if meta.file_type().is_symlink() {
            return err(StatusCode::FORBIDDEN, "symlink_not_allowed", "symlink entries are not served");
        }
    }
    let meta = match tokio::fs::metadata(&abs).await {
        Ok(m) if m.is_file() => m,
        Ok(_) => return err(StatusCode::BAD_REQUEST, "not_a_file", "not a file"),
        Err(_) => return err(StatusCode::NOT_FOUND, "not_found", "media file not found"),
    };
    let file = match tokio::fs::File::open(&abs).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return err(StatusCode::NOT_FOUND, "not_found", "media file not found")
        }
        Err(e) => return err_internal(&e.to_string()),
    };
    state.log("info", "media", format!("stream {name} ({} bytes)", meta.len()));
    stream_media(file, meta.len(), &name, mime_for_media(&name), &headers, state.config.perf.effective_transfer_buffer_bytes()).await
}

/// Thumbnail endpoint. Generation is not implemented (no image/video
/// decoder bundled — see thumbnails.rs), so this answers an honest 501
/// with a placeholder hint for the web UI, unless a cached thumbnail
/// somehow exists (future generator), which is served from the bounded
/// cache. Disabled in config is also 501, never a fabricated image.
pub async fn media_thumbnail(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    let (_root, _reference) = match resolve_media_id(&state, &id) {
        Ok(v) => v,
        Err(r) => return r,
    };
    // Thermal >= 3 disables thumbnails effectively (Phase 5).
    if !state.thumbnails_effective() {
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({
                "error": {
                    "code": "thumbnails_disabled",
                    "message": "thumbnails are disabled in config; use a placeholder",
                },
                "placeholder": true,
            })),
        )
            .into_response();
    }
    if let Some(path) = state.thumbnail_cache.get(&id) {
        if let Ok(bytes) = tokio::fs::read(&path).await {
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "image/jpeg")
                .header(header::CONTENT_LENGTH, bytes.len())
                .header(header::CACHE_CONTROL, "private, max-age=86400")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| err_internal("body error"));
        }
    }
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "error": {
                "code": "thumbnail_unavailable",
                "message": "thumbnail generation is not implemented in this build (no image decoder bundled); use a placeholder",
            },
            "placeholder": true,
        })),
    )
        .into_response()
}
