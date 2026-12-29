//! Static website serving: `GET|HEAD /sites/{slug}/{*path}`.
//!
//! Static only, root-isolated: path sites resolve through
//! `files::resolve_in_root` (canonical + symlink-escape checks) and any
//! symlink component under the root is refused; SAF sites navigate by
//! name through the SafBridge (list/stat/open fd). Directory requests
//! serve `index.html`; misses serve the site's `404.html` when present.
//! Conditional caching (ETag/Last-Modified) and Range are supported;
//! gzip is not (no compression dependency — see cache.rs).

use super::cache::{cache_control_for, etag_for, http_date, if_none_match_matches, parse_http_date};
use super::mime::mime_for_site_file;
use crate::api::{err, err_internal, optional_auth, saf_blocking};
use crate::config::WebsiteConfig;
use crate::files::{modified_unix_of, parse_range, resolve_in_root, FileError};
use crate::files::SAF_DIR_MIME;
use crate::saf::{self, SafEntry};
use crate::state::SharedState;
use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, Method, StatusCode},
    response::Response,
};
use std::path::PathBuf;
use tokio::io::AsyncSeekExt;
use tokio_util::io::ReaderStream;

const MAX_SEGMENTS: usize = 32;

pub async fn serve_site_root(
    state: State<SharedState>,
    method: Method,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Response {
    serve(&state, &method, &headers, &slug, "").await
}

pub async fn serve_site(
    state: State<SharedState>,
    method: Method,
    headers: HeaderMap,
    Path((slug, path)): Path<(String, String)>,
) -> Response {
    serve(&state, &method, &headers, &slug, &path).await
}

/// Split and validate the in-site path. Axum has already percent-decoded
/// the wildcard once, so `%2e%2e%2f` arrives as `../` and is caught here;
/// double-encoded input stays a literal filename and simply 404s.
fn segments(path: &str) -> Result<Vec<String>, Response> {
    let mut out = Vec::new();
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains('\\') || seg.contains('\0') {
            return Err(err(
                StatusCode::FORBIDDEN,
                "path_traversal",
                "path escapes the website root",
            ));
        }
        out.push(seg.to_string());
    }
    if out.len() > MAX_SEGMENTS {
        return Err(err(StatusCode::BAD_REQUEST, "invalid_path", "path too deep"));
    }
    Ok(out)
}

async fn serve(
    state: &SharedState,
    method: &Method,
    headers: &HeaderMap,
    slug: &str,
    path: &str,
) -> Response {
    let site = match state.websites_snapshot().into_iter().find(|s| s.slug == slug) {
        Some(s) => s,
        None => return err(StatusCode::NOT_FOUND, "not_found", "unknown website"),
    };
    if !site.enabled {
        return err(StatusCode::SERVICE_UNAVAILABLE, "site_disabled", "website is disabled");
    }
    if !site.public && optional_auth(state, headers).is_none() {
        state.log("warn", "websites", format!("unauthenticated request for private site {slug}"));
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "authentication required");
    }
    let segs = match segments(path) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let head_only = *method == Method::HEAD;
    if site.is_saf() {
        serve_saf(state, &site, &segs, headers, head_only).await
    } else {
        serve_path(state, &site, &segs, headers, head_only).await
    }
}

// ---------- path sites ----------

/// Resolve inside the site root, refusing symlink components (the root
/// itself may be a symlink, e.g. Android storage paths).
fn resolve_site_path(site: &WebsiteConfig, segs: &[String]) -> Result<PathBuf, Response> {
    let root = site.path.clone().ok_or_else(|| {
        err(StatusCode::SERVICE_UNAVAILABLE, "root_unavailable", "site has no path")
    })?;
    let rel = segs.join("/");
    let resolved = resolve_in_root(&root, &rel).map_err(|e| match e {
        FileError::RootMissing => err(
            StatusCode::SERVICE_UNAVAILABLE,
            "root_unavailable",
            "website directory does not exist",
        ),
        other => err(StatusCode::FORBIDDEN, other.code(), other.message()),
    })?;
    let mut candidate = root.clone();
    for seg in segs {
        candidate.push(seg);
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

async fn serve_path(
    state: &SharedState,
    site: &WebsiteConfig,
    segs: &[String],
    headers: &HeaderMap,
    head_only: bool,
) -> Response {
    let mut target = match resolve_site_path(site, segs) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let mut name = segs.last().cloned().unwrap_or_default();
    match std::fs::metadata(&target) {
        Ok(meta) if meta.is_dir() => {
            target = target.join("index.html");
            name = "index.html".to_string();
            // Phase 6 audit: resolve_site_path refuses symlink
            // components in the URL path, but the appended
            // index.html was never checked — a symlinked index.html
            // could escape the site root on a public site.
            if std::fs::symlink_metadata(&target)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                return err(
                    StatusCode::FORBIDDEN,
                    "symlink_not_allowed",
                    "symlink entries are not served",
                );
            }
            if !target.is_file() {
                return site_404_path(state, site, headers, head_only).await;
            }
        }
        Ok(meta) if meta.is_file() => {}
        _ => return site_404_path(state, site, headers, head_only).await,
    }
    let meta = match std::fs::metadata(&target) {
        Ok(m) => m,
        Err(_) => return site_404_path(state, site, headers, head_only).await,
    };
    let file = match tokio::fs::File::open(&target).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return site_404_path(state, site, headers, head_only).await
        }
        Err(e) => return err_internal(&e.to_string()),
    };
    stream_file(
        file,
        meta.len(),
        modified_unix_of(&meta),
        &name,
        site.public,
        headers,
        head_only,
        StatusCode::OK,
        state.config.perf.effective_transfer_buffer_bytes(),
    )
    .await
}

async fn site_404_path(
    state: &SharedState,
    site: &WebsiteConfig,
    headers: &HeaderMap,
    head_only: bool,
) -> Response {
    if let Ok(custom) = resolve_site_path(site, &["404.html".to_string()]) {
        if let Ok(meta) = std::fs::metadata(&custom) {
            if meta.is_file() {
                if let Ok(file) = tokio::fs::File::open(&custom).await {
                    return stream_file(
                        file,
                        meta.len(),
                        modified_unix_of(&meta),
                        "404.html",
                        site.public,
                        headers,
                        head_only,
                        StatusCode::NOT_FOUND,
                        state.config.perf.effective_transfer_buffer_bytes(),
                    )
                    .await;
                }
            }
        }
    }
    err(StatusCode::NOT_FOUND, "not_found", "file not found in website")
}

// ---------- SAF sites ----------

/// Navigate a SAF tree by entry names. Returns the final entry;
/// `Err(())` = not found (caller serves custom 404), other errors are
/// already-shaped responses (revoked permission etc.).
async fn saf_navigate(
    tree_uri: &str,
    segs: &[String],
) -> Result<SafEntry, Result<(), Response>> {
    if segs.is_empty() {
        let uri = tree_uri.to_string();
        return saf_blocking(move || saf::stat(&uri, ""))
            .await
            .map_err(|r| Err(r));
    }
    let mut parent_doc = String::new();
    let mut current: Option<SafEntry> = None;
    for seg in segs {
        let uri = tree_uri.to_string();
        let parent = parent_doc.clone();
        let children = saf_blocking(move || saf::list_children(&uri, &parent))
            .await
            .map_err(|r| Err(r))?;
        match children.into_iter().find(|c| &c.name == seg) {
            Some(entry) => {
                parent_doc = entry.doc_id.clone();
                current = Some(entry);
            }
            None => return Err(Ok(())),
        }
    }
    current.ok_or(Ok(()))
}

async fn serve_saf(
    state: &SharedState,
    site: &WebsiteConfig,
    segs: &[String],
    headers: &HeaderMap,
    head_only: bool,
) -> Response {
    let tree_uri = match &site.tree_uri {
        Some(u) => u.clone(),
        None => {
            return err(
                StatusCode::SERVICE_UNAVAILABLE,
                "root_unavailable",
                "SAF site has no tree_uri",
            )
        }
    };
    let mut entry = match saf_navigate(&tree_uri, segs).await {
        Ok(e) => e,
        Err(Ok(())) => return site_404_saf(state, site, &tree_uri, headers, head_only).await,
        Err(Err(r)) => {
            state.log("warn", "websites", format!("SAF site {} unavailable", site.slug));
            return r;
        }
    };
    let mut name = entry.name.clone();
    if entry.mime == SAF_DIR_MIME || segs.is_empty() {
        // Directory (or tree root): serve its index.html.
        let mut index_segs = segs.to_vec();
        index_segs.push("index.html".to_string());
        match saf_navigate(&tree_uri, &index_segs).await {
            Ok(e) if e.mime != SAF_DIR_MIME => {
                entry = e;
                name = "index.html".to_string();
            }
            Ok(_) => return site_404_saf(state, site, &tree_uri, headers, head_only).await,
            Err(Ok(())) => return site_404_saf(state, site, &tree_uri, headers, head_only).await,
            Err(Err(r)) => return r,
        }
    }
    stream_saf_entry(state, site, &tree_uri, &entry, &name, headers, head_only, StatusCode::OK).await
}

async fn site_404_saf(
    state: &SharedState,
    site: &WebsiteConfig,
    tree_uri: &str,
    headers: &HeaderMap,
    head_only: bool,
) -> Response {
    if let Ok(entry) = saf_navigate(tree_uri, &["404.html".to_string()]).await {
        if entry.mime != SAF_DIR_MIME {
            return stream_saf_entry(
                state,
                site,
                tree_uri,
                &entry,
                "404.html",
                headers,
                head_only,
                StatusCode::NOT_FOUND,
            )
            .await;
        }
    }
    err(StatusCode::NOT_FOUND, "not_found", "file not found in website")
}

async fn stream_saf_entry(
    state: &SharedState,
    site: &WebsiteConfig,
    tree_uri: &str,
    entry: &SafEntry,
    name: &str,
    headers: &HeaderMap,
    head_only: bool,
    status: StatusCode,
) -> Response {
    let uri = tree_uri.to_string();
    let doc = entry.doc_id.clone();
    let file = match saf_blocking(move || saf::open_read(&uri, &doc)).await {
        Ok(f) => tokio::fs::File::from_std(f),
        Err(r) => return r,
    };
    let len = if entry.size > 0 {
        entry.size
    } else {
        file.metadata().await.map(|m| m.len()).unwrap_or(0)
    };
    stream_file(
        file,
        len,
        entry.modified_unix,
        name,
        site.public,
        headers,
        head_only,
        status,
        state.config.perf.effective_transfer_buffer_bytes(),
    )
    .await
}

// ---------- shared streaming with conditional cache + Range ----------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_file(
    mut file: tokio::fs::File,
    len: u64,
    modified_unix: i64,
    name: &str,
    public: bool,
    headers: &HeaderMap,
    head_only: bool,
    status: StatusCode,
    buffer_bytes: usize,
) -> Response {
    let etag = etag_for(len, modified_unix);
    let cache_control = cache_control_for(name, public);
    // Conditional requests (only for successful responses).
    if status == StatusCode::OK {
        if let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
            if if_none_match_matches(inm, &etag) {
                return not_modified(&etag, cache_control, modified_unix);
            }
        } else if let Some(ims) =
            headers.get(header::IF_MODIFIED_SINCE).and_then(|v| v.to_str().ok())
        {
            if let Some(since) = parse_http_date(ims) {
                if modified_unix > 0 && modified_unix <= since {
                    return not_modified(&etag, cache_control, modified_unix);
                }
            }
        }
    }
    // Range (single range; multi-range falls back to a full 200).
    let range_header = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (start, end, partial) = match range_header {
        Some(h) if h.starts_with("bytes=") && !h.contains(',') => {
            match parse_range(h, len) {
                Some((s, e)) => (s, e, true),
                None => {
                    return Response::builder()
                        .status(StatusCode::RANGE_NOT_SATISFIABLE)
                        .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::json!({"error":{"code":"range_not_satisfiable","message":"range not satisfiable"}})
                                .to_string(),
                        ))
                        .unwrap_or_else(|_| err_internal("body error"));
                }
            }
        }
        _ => (0, len.saturating_sub(1), false),
    };
    if start > 0 && file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return err(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "range_not_satisfiable",
            "file is not seekable for this range",
        );
    }
    let take = if len == 0 { 0 } else { end - start + 1 };
    let mut builder = Response::builder()
        .status(if partial { StatusCode::PARTIAL_CONTENT } else { status })
        .header(header::CONTENT_TYPE, mime_for_site_file(name))
        .header(header::CONTENT_LENGTH, take)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, cache_control);
    if modified_unix > 0 {
        builder = builder.header(header::LAST_MODIFIED, http_date(modified_unix));
    }
    if partial {
        builder = builder.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
    }
    if head_only {
        return builder.body(Body::empty()).unwrap_or_else(|_| err_internal("body error"));
    }
    let reader = ReaderStream::with_capacity(tokio::io::AsyncReadExt::take(file, take), buffer_bytes);
    builder.body(Body::from_stream(reader)).unwrap_or_else(|_| err_internal("body error"))
}

fn not_modified(etag: &str, cache_control: &str, modified_unix: i64) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::NOT_MODIFIED)
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, cache_control);
    if modified_unix > 0 {
        builder = builder.header(header::LAST_MODIFIED, http_date(modified_unix));
    }
    builder.body(Body::empty()).unwrap_or_else(|_| err_internal("body error"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_validation() {
        assert_eq!(segments("").unwrap(), Vec::<String>::new());
        assert_eq!(segments("a/b.txt").unwrap(), ["a", "b.txt"]);
        assert_eq!(segments("/a//b/").unwrap(), ["a", "b"]);
        assert!(segments("../secret").is_err());
        assert!(segments("a/../../secret").is_err());
        assert!(segments("a\\b").is_err());
    }
}
