use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Resolve a user-supplied relative path inside the sandbox root.
/// Rejects absolute paths, `..` traversal, and symlink escapes by
/// canonicalizing and verifying the result stays under the root.
/// For not-yet-existing targets (upload/mkdir/rename destination) the
/// parent directory is canonicalized instead.
pub fn resolve_in_root(root: &Path, user_path: &str) -> Result<PathBuf, FileError> {
    let root_canon = root.canonicalize().map_err(|_| FileError::RootMissing)?;
    let rel = Path::new(user_path.trim_start_matches('/'));
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(c) => clean.push(c),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FileError::Traversal);
            }
        }
    }
    let candidate = root_canon.join(&clean);
    // Canonicalize the deepest existing ancestor, then re-append the rest.
    let mut existing = candidate.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if existing.exists() {
            break;
        }
        match existing.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                existing.pop();
            }
            None => return Err(FileError::Traversal),
        }
    }
    let existing_canon = existing.canonicalize().map_err(|_| FileError::NotFound)?;
    if !existing_canon.starts_with(&root_canon) {
        return Err(FileError::Traversal);
    }
    let mut resolved = existing_canon;
    for part in tail.iter().rev() {
        resolved.push(part);
    }
    if !resolved.starts_with(&root_canon) {
        return Err(FileError::Traversal);
    }
    Ok(resolved)
}

#[derive(Debug, PartialEq)]
pub enum FileError {
    Traversal,
    NotFound,
    RootMissing,
    InvalidName,
}

impl FileError {
    /// Stable snake_case code for the `{error:{code,message}}` envelope.
    pub fn code(&self) -> &'static str {
        match self {
            FileError::Traversal => "path_traversal",
            FileError::NotFound => "not_found",
            FileError::RootMissing => "root_unavailable",
            FileError::InvalidName => "invalid_name",
        }
    }
    pub fn message(&self) -> &'static str {
        match self {
            FileError::Traversal => "path escapes the shared directory",
            FileError::NotFound => "not found",
            FileError::RootMissing => "shared directory does not exist",
            FileError::InvalidName => "invalid file name",
        }
    }
}

/// Validate a single file/dir name (no separators, no dotfiles trickery).
pub fn validate_name(name: &str) -> Result<(), FileError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.chars().any(|c| c.is_control())
        || name.trim() != name
        || name.len() > 255
    {
        return Err(FileError::InvalidName);
    }
    Ok(())
}

#[derive(Serialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix: i64,
}

pub fn list_dir(path: &Path) -> std::io::Result<Vec<DirEntry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        entries.push(DirEntry {
            name: entry.file_name().to_string_lossy().to_string(),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_unix,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(entries)
}

/// Parse an HTTP Range header ("bytes=start-end", "bytes=start-",
/// "bytes=-suffix") against a file length. Returns (start, end_inclusive).
pub fn parse_range(header: &str, len: u64) -> Option<(u64, u64)> {
    let spec = header.strip_prefix("bytes=")?.trim();
    if spec.contains(',') {
        return None; // multi-range not supported; caller serves full body
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if len == 0 {
        return None;
    }
    if start_s.is_empty() {
        // suffix range: last N bytes
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = len.saturating_sub(suffix);
        return Some((start, len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= len {
        return None;
    }
    let end = if end_s.is_empty() {
        len - 1
    } else {
        end_s.parse::<u64>().ok()?.min(len - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

pub fn mime_for(path: &Path) -> &'static str {
    mime_for_name(&path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
}

pub fn mime_for_name(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "txt" | "md" | "log" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}


// ---------- Phase 2 entry model ----------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Capabilities {
    pub rename: bool,
    pub delete: bool,
    pub r#move: bool,
    pub copy: bool,
    pub write: bool,
}

impl Capabilities {
    /// Capabilities for an entry in a root with effective `read_only`.
    /// The root entry itself can never be renamed/deleted/moved/copied,
    /// but may accept writes (uploads / new folders) when writable.
    /// `copy` stays true for entries in a read-only root: copying *out*
    /// to a writable root does not mutate the source (the destination
    /// root's read-only flag is what gates a copy).
    pub fn for_entry(read_only: bool, is_root: bool) -> Self {
        let mutable = !read_only && !is_root;
        Capabilities {
            rename: mutable,
            delete: mutable,
            r#move: mutable,
            copy: !is_root,
            write: !read_only,
        }
    }
}

/// API v1 file entry:
/// `{id,name,is_dir,size,modified_unix,mime,root_id,capabilities}`.
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix: i64,
    pub mime: String,
    pub root_id: String,
    pub capabilities: Capabilities,
}

pub const DIR_MIME: &str = "inode/directory";
/// SAF directory mime type (DocumentsContract.Document.MIME_TYPE_DIR).
pub const SAF_DIR_MIME: &str = "vnd.android.document/directory";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SortKey {
    Name,
    Size,
    Modified,
}

impl SortKey {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "name" => Some(SortKey::Name),
            "size" => Some(SortKey::Size),
            "modified" => Some(SortKey::Modified),
            _ => None,
        }
    }
}

/// Sort entries: directories always first (file-manager convention),
/// then by the requested key/order, name as a stable tiebreak.
pub fn sort_entries(entries: &mut [Entry], key: SortKey, ascending: bool) {
    entries.sort_by(|a, b| {
        let dirs = b.is_dir.cmp(&a.is_dir);
        if dirs != std::cmp::Ordering::Equal {
            return dirs;
        }
        let primary = match key {
            SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Modified => a.modified_unix.cmp(&b.modified_unix),
        };
        let primary = if ascending { primary } else { primary.reverse() };
        primary.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// Filter by case-insensitive name substring (current directory only,
/// not recursive), sort, then paginate. Returns `(page, total)`.
pub fn filter_sort_paginate(
    mut entries: Vec<Entry>,
    query: Option<&str>,
    key: SortKey,
    ascending: bool,
    offset: usize,
    limit: usize,
) -> (Vec<Entry>, usize) {
    if let Some(q) = query.map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty()) {
        entries.retain(|e| e.name.to_lowercase().contains(&q));
    }
    sort_entries(&mut entries, key, ascending);
    let total = entries.len();
    let page = entries.into_iter().skip(offset).take(limit).collect();
    (page, total)
}

/// Read-only gate shared by all mutations. `Err` carries the stable
/// error code so handlers can map it straight into the error envelope.
pub fn check_writable(global_read_only: bool, root_read_only: bool) -> Result<(), &'static str> {
    if global_read_only || root_read_only {
        Err("read_only")
    } else {
        Ok(())
    }
}

/// Anti-overwrite gate: destinations must not already exist.
pub fn check_no_conflict(destination_exists: bool) -> Result<(), &'static str> {
    if destination_exists {
        Err("conflict")
    } else {
        Ok(())
    }
}

pub fn modified_unix_of(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root() -> PathBuf {
        // Unique per call: tests run in parallel and must not share a root.
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("nodeva-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/file.txt"), b"hello").unwrap();
        dir
    }

    #[test]
    fn traversal_is_rejected() {
        let root = temp_root();
        for evil in ["../secret", "sub/../../secret", "..", "/etc/passwd", "sub/../../../etc/passwd"] {
            let r = resolve_in_root(&root, evil);
            if evil == "/etc/passwd" {
                // Leading slash is stripped, then it resolves INSIDE root
                // (root/etc/passwd) which does not exist but cannot escape.
                let p = r.unwrap();
                assert!(p.starts_with(root.canonicalize().unwrap()));
            } else {
                assert_eq!(r, Err(FileError::Traversal), "must reject {evil}");
            }
        }
    }

    #[test]
    fn normal_paths_resolve_inside_root() {
        let root = temp_root();
        let p = resolve_in_root(&root, "sub/file.txt").unwrap();
        assert!(p.ends_with("sub/file.txt"));
        let p2 = resolve_in_root(&root, "sub/new-upload.bin").unwrap();
        assert!(p2.starts_with(root.canonicalize().unwrap()));
        let p3 = resolve_in_root(&root, "").unwrap();
        assert_eq!(p3, root.canonicalize().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_rejected() {
        let root = temp_root();
        std::os::unix::fs::symlink("/etc", root.join("escape")).unwrap();
        assert_eq!(resolve_in_root(&root, "escape/passwd"), Err(FileError::Traversal));
    }

    #[test]
    fn range_parsing() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=0-99999", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=abc", 1000), None);
        assert_eq!(parse_range("items=0-10", 1000), None);
    }

    #[test]
    fn name_validation() {
        assert!(validate_name("photo.jpg").is_ok());
        assert!(validate_name("../evil").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name("").is_err());
        assert!(validate_name("..").is_err());
    }

    fn entry(name: &str, is_dir: bool, size: u64, modified: i64) -> Entry {
        Entry {
            id: name.to_string(),
            name: name.to_string(),
            is_dir,
            size,
            modified_unix: modified,
            mime: "text/plain".into(),
            root_id: "shared".into(),
            capabilities: Capabilities::for_entry(false, false),
        }
    }

    #[test]
    fn sorting_and_pagination() {
        let entries = vec![
            entry("b.txt", false, 300, 30),
            entry("Folder", true, 0, 10),
            entry("a.txt", false, 100, 20),
            entry("c.txt", false, 200, 40),
        ];
        let (page, total) = filter_sort_paginate(entries.clone(), None, SortKey::Name, true, 0, 10);
        assert_eq!(total, 4);
        assert_eq!(page.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
                   ["Folder", "a.txt", "b.txt", "c.txt"], "dirs first, then name");
        let (page, _) = filter_sort_paginate(entries.clone(), None, SortKey::Size, false, 0, 10);
        assert_eq!(page.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
                   ["Folder", "b.txt", "c.txt", "a.txt"], "size desc, dirs still first");
        let (page, _) = filter_sort_paginate(entries.clone(), None, SortKey::Modified, true, 1, 2);
        assert_eq!(page.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
                   ["a.txt", "b.txt"], "offset/limit window");
        let (page, total) = filter_sort_paginate(entries, Some("TXT"), SortKey::Name, true, 0, 10);
        assert_eq!(total, 3, "case-insensitive substring filter");
        assert_eq!(page.len(), 3);
        assert!(SortKey::parse("bogus").is_none());
    }

    #[test]
    fn read_only_and_conflict_gates() {
        assert!(check_writable(false, false).is_ok());
        assert_eq!(check_writable(true, false), Err("read_only"));
        assert_eq!(check_writable(false, true), Err("read_only"));
        assert!(check_no_conflict(false).is_ok());
        assert_eq!(check_no_conflict(true), Err("conflict"));
        let ro = Capabilities::for_entry(true, false);
        assert!(!ro.rename && !ro.delete && !ro.r#move && !ro.write);
        assert!(ro.copy, "copying out of a read-only root is allowed");
        let root = Capabilities::for_entry(false, true);
        assert!(!root.rename && !root.delete && !root.copy && root.write);
    }
}
