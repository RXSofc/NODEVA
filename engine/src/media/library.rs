//! Media library scanning over `media_roots` (path + SAF).
//!
//! Deliberately lazy/bounded, no index and no full scan:
//! - browse (`path` given, no `q`): direct children of that folder only;
//! - search (`q` given) or library view (no `path`): recursive walk
//!   bounded by depth, scanned entries and collected results; hitting a
//!   bound sets `truncated: true` instead of scanning forever.
//! Empty `media_roots` means no media is exposed — file roots are never
//! reused implicitly.

use super::metadata::{classify, classify_mime_or_name, mime_for_media, MediaKind};
use crate::api::{err, saf_blocking};
use crate::config::SharedRoot;
use crate::files::{modified_unix_of, resolve_in_root, SAF_DIR_MIME};
use crate::ids::encode_file_id;
use crate::saf;
use crate::state::SharedState;
use axum::{http::StatusCode, response::Response};
use serde::Serialize;

pub const MAX_DEPTH: usize = 8;
pub const MAX_SCANNED: usize = 10_000;
pub const MAX_RESULTS: usize = 5_000;

#[derive(Debug, Clone, Serialize)]
pub struct MediaItem {
    pub id: String,
    pub name: String,
    pub kind: String, // audio | video
    pub size: u64,
    pub modified_unix: i64,
    pub mime: String,
    pub root_id: String,
    pub relative: String,
}

pub struct ScanOutcome {
    pub items: Vec<MediaItem>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TypeFilter {
    All,
    Audio,
    Video,
}

impl TypeFilter {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "all" => Some(TypeFilter::All),
            "audio" => Some(TypeFilter::Audio),
            "video" => Some(TypeFilter::Video),
            _ => None,
        }
    }
    fn accepts(&self, kind: MediaKind) -> bool {
        match self {
            TypeFilter::All => true,
            TypeFilter::Audio => kind == MediaKind::Audio,
            TypeFilter::Video => kind == MediaKind::Video,
        }
    }
}

pub struct ScanQuery<'a> {
    /// Folder to start from (relative, "" = root). Browse mode when
    /// `recursive` is false.
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub filter: TypeFilter,
    pub recursive: bool,
}

fn matches_query(name: &str, query: Option<&str>) -> bool {
    match query.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty()) {
        None => true,
        Some(q) => name.to_lowercase().contains(&q),
    }
}

/// Scan one root. Errors are shaped responses (missing/revoked root,
/// traversal, unknown folder) so callers can return them directly.
pub async fn scan_root(
    _state: &SharedState,
    root: &SharedRoot,
    query: &ScanQuery<'_>,
) -> Result<ScanOutcome, Response> {
    if root.is_saf() {
        scan_saf_root(root, query).await
    } else {
        scan_path_root(root, query)
    }
}

fn scan_path_root(root: &SharedRoot, query: &ScanQuery<'_>) -> Result<ScanOutcome, Response> {
    let base = root.path.clone().ok_or_else(|| {
        err(StatusCode::SERVICE_UNAVAILABLE, "root_unavailable", "media root has no path")
    })?;
    let start = resolve_in_root(&base, query.path).map_err(|e| {
        let status = match e.code() {
            "path_traversal" => StatusCode::FORBIDDEN,
            "root_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::NOT_FOUND,
        };
        err(status, e.code(), e.message())
    })?;
    match std::fs::metadata(&start) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(err(StatusCode::BAD_REQUEST, "not_a_directory", "not a directory")),
        Err(_) => {
            return Err(if query.path.is_empty() {
                err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "root_unavailable",
                    "media directory does not exist",
                )
            } else {
                err(StatusCode::NOT_FOUND, "not_found", "folder not found")
            })
        }
    }
    let mut out = ScanOutcome { items: Vec::new(), truncated: false };
    let mut scanned = 0usize;
    // Stack of (absolute dir, relative prefix, depth).
    let start_rel = query.path.trim_matches('/').to_string();
    let mut stack = vec![(start, start_rel, 0usize)];
    while let Some((dir, rel, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue, // unreadable subfolder: skip, keep going
        };
        for entry in entries.flatten() {
            scanned += 1;
            if scanned > MAX_SCANNED || out.items.len() >= MAX_RESULTS {
                out.truncated = true;
                return Ok(out);
            }
            if entry.file_type().map(|t| t.is_symlink()).unwrap_or(false) {
                continue; // symlinks are not served anywhere in NODEVA
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let child_rel = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.is_dir() {
                if query.recursive && depth < MAX_DEPTH {
                    stack.push((entry.path(), child_rel, depth + 1));
                }
            } else if meta.is_file() {
                if let Some(kind) = classify(&name) {
                    if query.filter.accepts(kind) && matches_query(&name, query.query) {
                        out.items.push(MediaItem {
                            id: encode_file_id(&root.id, &child_rel),
                            name: name.clone(),
                            kind: kind.as_str().to_string(),
                            size: meta.len(),
                            modified_unix: modified_unix_of(&meta),
                            mime: mime_for_media(&name).to_string(),
                            root_id: root.id.clone(),
                            relative: child_rel,
                        });
                    }
                }
            }
        }
    }
    Ok(out)
}

async fn scan_saf_root(root: &SharedRoot, query: &ScanQuery<'_>) -> Result<ScanOutcome, Response> {
    let tree_uri = root.tree_uri.clone().ok_or_else(|| {
        err(StatusCode::SERVICE_UNAVAILABLE, "root_unavailable", "SAF media root has no tree_uri")
    })?;
    // Resolve the start folder by name segments.
    let mut parent_doc = String::new();
    let start_rel = query.path.trim_matches('/').to_string();
    for seg in start_rel.split('/').filter(|s| !s.is_empty()) {
        if seg == ".." || seg.contains('\\') {
            return Err(err(StatusCode::FORBIDDEN, "path_traversal", "invalid media path"));
        }
        let uri = tree_uri.clone();
        let parent = parent_doc.clone();
        let children = saf_blocking(move || saf::list_children(&uri, &parent)).await?;
        match children.into_iter().find(|c| c.name == seg && c.mime == SAF_DIR_MIME) {
            Some(entry) => parent_doc = entry.doc_id,
            None => return Err(err(StatusCode::NOT_FOUND, "not_found", "folder not found")),
        }
    }
    let mut out = ScanOutcome { items: Vec::new(), truncated: false };
    let mut scanned = 0usize;
    let mut stack = vec![(parent_doc, start_rel, 0usize)];
    while let Some((parent, rel, depth)) = stack.pop() {
        let uri = tree_uri.clone();
        let children = saf_blocking(move || saf::list_children(&uri, &parent)).await?;
        for entry in children {
            scanned += 1;
            if scanned > MAX_SCANNED || out.items.len() >= MAX_RESULTS {
                out.truncated = true;
                return Ok(out);
            }
            let child_rel =
                if rel.is_empty() { entry.name.clone() } else { format!("{rel}/{}", entry.name) };
            if entry.mime == SAF_DIR_MIME {
                if query.recursive && depth < MAX_DEPTH {
                    stack.push((entry.doc_id.clone(), child_rel, depth + 1));
                }
            } else if let Some(kind) = classify_mime_or_name(&entry.mime, &entry.name) {
                if query.filter.accepts(kind) && matches_query(&entry.name, query.query) {
                    out.items.push(MediaItem {
                        id: encode_file_id(&root.id, &entry.doc_id),
                        name: entry.name.clone(),
                        kind: kind.as_str().to_string(),
                        size: entry.size,
                        modified_unix: entry.modified_unix,
                        mime: if entry.mime.is_empty() {
                            mime_for_media(&entry.name).to_string()
                        } else {
                            entry.mime.clone()
                        },
                        root_id: root.id.clone(),
                        relative: child_rel,
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Sort in place. `name` ascending; `size`/`modified`/`recent`
/// descending (largest/newest first, what a media UI wants).
pub fn sort_items(items: &mut [MediaItem], sort: &str) {
    match sort {
        "size" => items.sort_by(|a, b| {
            b.size.cmp(&a.size).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        "modified" | "recent" => items.sort_by(|a, b| {
            b.modified_unix
                .cmp(&a.modified_unix)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        _ => items.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.relative.cmp(&b.relative))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, size: u64, modified: i64) -> MediaItem {
        MediaItem {
            id: name.into(),
            name: name.into(),
            kind: "audio".into(),
            size,
            modified_unix: modified,
            mime: "audio/mpeg".into(),
            root_id: "m".into(),
            relative: name.into(),
        }
    }

    #[test]
    fn sorting() {
        let mut items = vec![item("b.mp3", 10, 5), item("A.mp3", 30, 1), item("c.mp3", 20, 9)];
        sort_items(&mut items, "name");
        assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["A.mp3", "b.mp3", "c.mp3"]);
        sort_items(&mut items, "size");
        assert_eq!(items[0].name, "A.mp3");
        sort_items(&mut items, "recent");
        assert_eq!(items[0].name, "c.mp3");
        assert!(TypeFilter::parse("bogus").is_none());
    }
}
