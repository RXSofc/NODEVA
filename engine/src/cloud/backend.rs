//! Storage backends for sync: a path root (direct filesystem, sandboxed
//! by `files::resolve_in_root`) or a SAF root (through `SafBridge` fds).
//! Copies stream in `perf.transfer_buffer_kib` chunks (default
//! 64 KiB) to a `<name>.nodeva-part`
//! temp on the destination, verify its SHA-256 against the source
//! hash computed while streaming, and only then replace the original
//! (atomic rename on path roots; rename-swap with backup on SAF).
//! The original is never deleted before the replacement is verified.

use super::hash::{hash_reader_with_capacity, Sha256};
use crate::config::{RootKind, SharedRoot};
use crate::files::{resolve_in_root, validate_name, SAF_DIR_MIME};
use crate::saf;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_SCAN_FILES: usize = 50_000;
pub const MAX_SCAN_DEPTH: usize = 32;
pub const PART_SUFFIX: &str = ".nodeva-part";

#[derive(Debug, Clone)]
pub struct CloudError {
    pub code: String,
    pub message: String,
    /// Transient IO errors are retried (bounded, exponential backoff).
    pub transient: bool,
}

impl CloudError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.to_string(), message: message.into(), transient: false }
    }
    pub fn cancelled() -> Self {
        Self::new("cancelled", "sync cancelled")
    }
    pub fn is_cancelled(&self) -> bool {
        self.code == "cancelled"
    }
    fn io(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        let (code, transient) = match e.kind() {
            NotFound => ("not_found", false),
            PermissionDenied => ("permission_denied", false),
            AlreadyExists => ("conflict", false),
            StorageFull => ("insufficient_storage", false),
            _ => ("io_error", true),
        };
        Self { code: code.to_string(), message: e.to_string(), transient }
    }
}

impl From<std::io::Error> for CloudError {
    fn from(e: std::io::Error) -> Self {
        Self::io(e)
    }
}
impl From<saf::SafError> for CloudError {
    fn from(e: saf::SafError) -> Self {
        Self { code: e.code, message: e.message, transient: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileMeta {
    pub size: u64,
    pub mtime: i64,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub files: BTreeMap<String, FileMeta>,
    pub truncated: bool,
    /// Relative paths rejected (invalid name, symlink, non-UTF8).
    pub invalid: Vec<String>,
    /// Stale `.nodeva-part` temps from an interrupted run.
    pub stale_parts: Vec<String>,
}

pub enum Backend {
    Path { root_id: String, root: PathBuf, buffer_bytes: usize },
    Saf {
        root_id: String,
        tree_uri: String,
        buffer_bytes: usize,
        /// rel path -> documentId (files and dirs), filled by scan.
        doc_ids: BTreeMap<String, String>,
        /// rel path -> parent documentId ("" = tree root).
        parents: BTreeMap<String, String>,
    },
}

impl Backend {
    pub fn from_root(root: &SharedRoot) -> Result<Backend, CloudError> {
        Self::from_root_with_buffer(root, crate::perf::DEFAULT_TRANSFER_BUFFER_BYTES)
    }

    pub fn from_root_with_buffer(
        root: &SharedRoot,
        buffer_bytes: usize,
    ) -> Result<Backend, CloudError> {
        match root.kind {
            RootKind::Path => {
                let path = root
                    .path
                    .clone()
                    .ok_or_else(|| CloudError::new("root_unavailable", "path root has no path"))?;
                if !path.is_dir() {
                    return Err(CloudError::new(
                        "root_unavailable",
                        format!("shared root {:?} is missing or not a directory", root.id),
                    ));
                }
                Ok(Backend::Path { root_id: root.id.clone(), root: path, buffer_bytes })
            }
            RootKind::Saf => {
                let tree_uri = root
                    .tree_uri
                    .clone()
                    .filter(|u| !u.trim().is_empty())
                    .ok_or_else(|| CloudError::new("root_unavailable", "saf root has no tree_uri"))?;
                if !saf::available() {
                    return Err(CloudError::new(
                        "root_unavailable",
                        format!("SAF root {:?} is unavailable (bridge down or permission revoked)", root.id),
                    ));
                }
                Ok(Backend::Saf {
                    root_id: root.id.clone(),
                    tree_uri,
                    buffer_bytes,
                    doc_ids: BTreeMap::new(),
                    parents: BTreeMap::new(),
                })
            }
        }
    }

    pub fn root_id(&self) -> &str {
        match self {
            Backend::Path { root_id, .. } | Backend::Saf { root_id, .. } => root_id,
        }
    }

    fn path_of(&self, rel: &str) -> Result<PathBuf, CloudError> {
        match self {
            Backend::Path { root, .. } => resolve_in_root(root, rel)
                .map_err(|e| CloudError::new(e.code(), e.message())),
            Backend::Saf { .. } => Err(CloudError::new("unsupported", "not a path root")),
        }
    }

    pub fn scan(&mut self) -> Result<Scan, CloudError> {
        match self {
            Backend::Path { root, .. } => Ok(scan_path(root)),
            Backend::Saf { tree_uri, doc_ids, parents, .. } => {
                scan_saf(tree_uri, doc_ids, parents)
            }
        }
    }

    pub fn stat(&mut self, rel: &str) -> Option<FileMeta> {
        match self {
            Backend::Path { .. } => {
                let path = self.path_of(rel).ok()?;
                let meta = std::fs::metadata(path).ok()?;
                if !meta.is_file() {
                    return None;
                }
                Some(FileMeta { size: meta.len(), mtime: crate::files::modified_unix_of(&meta) })
            }
            Backend::Saf { tree_uri, doc_ids, .. } => {
                let doc_id = doc_ids.get(rel)?.clone();
                let entry = saf::stat(tree_uri, &doc_id).ok()?;
                Some(FileMeta { size: entry.size, mtime: entry.modified_unix })
            }
        }
    }

    fn open_read(&mut self, rel: &str) -> Result<std::fs::File, CloudError> {
        match self {
            Backend::Path { .. } => Ok(std::fs::File::open(self.path_of(rel)?)?),
            Backend::Saf { tree_uri, doc_ids, .. } => {
                let doc_id = doc_ids
                    .get(rel)
                    .cloned()
                    .ok_or_else(|| CloudError::new("not_found", format!("{rel} not in SAF scan")))?;
                Ok(saf::open_read(tree_uri, &doc_id)?)
            }
        }
    }

    fn buffer_bytes(&self) -> usize {
        match self {
            Backend::Path { buffer_bytes, .. } | Backend::Saf { buffer_bytes, .. } => *buffer_bytes,
        }
    }

    pub fn hash_file(&mut self, rel: &str, cancel: &AtomicBool) -> Result<(String, u64), CloudError> {
        let capacity = self.buffer_bytes();
        let mut file = self.open_read(rel)?;
        hash_reader_with_capacity(&mut file, &|| cancel.load(Ordering::Relaxed), capacity).map_err(|e| {
            if cancel.load(Ordering::Relaxed) {
                CloudError::cancelled()
            } else {
                CloudError::io(e)
            }
        })
    }

    /// Free bytes on the destination filesystem when knowable
    /// (path roots via statvfs on unix; SAF providers don't expose it).
    pub fn available_space(&self) -> Option<u64> {
        match self {
            Backend::Path { root, .. } => available_space_path(root),
            Backend::Saf { .. } => None,
        }
    }

    pub fn delete(&mut self, rel: &str) -> Result<(), CloudError> {
        match self {
            Backend::Path { .. } => {
                let path = self.path_of(rel)?;
                std::fs::remove_file(path)?;
                Ok(())
            }
            Backend::Saf { tree_uri, doc_ids, parents, .. } => {
                let doc_id = doc_ids
                    .get(rel)
                    .cloned()
                    .ok_or_else(|| CloudError::new("not_found", format!("{rel} not in SAF scan")))?;
                saf::delete_document(tree_uri, &doc_id)?;
                doc_ids.remove(rel);
                parents.remove(rel);
                Ok(())
            }
        }
    }

    /// Rename/move within this root. Never overwrites an existing dest.
    pub fn rename_within(&mut self, from: &str, to: &str) -> Result<(), CloudError> {
        match self {
            Backend::Path { .. } => {
                let src = self.path_of(from)?;
                let dst = self.path_of(to)?;
                if dst.exists() {
                    return Err(CloudError::new("conflict", format!("{to} already exists")));
                }
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(src, dst)?;
                Ok(())
            }
            Backend::Saf { tree_uri, doc_ids, parents, .. } => {
                let doc_id = doc_ids
                    .get(from)
                    .cloned()
                    .ok_or_else(|| CloudError::new("not_found", format!("{from} not in SAF scan")))?;
                if doc_ids.contains_key(to) {
                    return Err(CloudError::new("conflict", format!("{to} already exists")));
                }
                let from_parent = parents.get(from).cloned().unwrap_or_default();
                let (to_dir, to_name) = split_rel(to);
                let to_parent = ensure_saf_dir(tree_uri, doc_ids, parents, &to_dir)?;
                let mut current = doc_id;
                if to_parent != from_parent {
                    if let Some(new_id) =
                        saf::move_document(tree_uri, &current, &from_parent, &to_parent)?
                    {
                        current = new_id;
                    }
                }
                let from_name = split_rel(from).1;
                if to_name != from_name {
                    current = saf::rename_document(tree_uri, &current, &to_name)?;
                }
                doc_ids.remove(from);
                parents.remove(from);
                doc_ids.insert(to.to_string(), current);
                parents.insert(to.to_string(), to_parent);
                Ok(())
            }
        }
    }

    /// Stream `src_rel` from `src` to `dest_rel` here via a verified
    /// `.nodeva-part` temp. Returns (sha256, bytes, dest_mtime).
    pub fn copy_from(
        &mut self,
        src: &mut Backend,
        src_rel: &str,
        dest_rel: &str,
        cancel: &AtomicBool,
        on_bytes: &dyn Fn(u64),
    ) -> Result<(String, u64, i64), CloudError> {
        validate_rel(dest_rel)?;
        let mut reader = src.open_read(src_rel)?;
        match self {
            Backend::Path { buffer_bytes, .. } => {
                let capacity = *buffer_bytes;
                let dest = self.path_of(dest_rel)?;
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let temp = part_path(&dest);
                let result = stream_to_temp_path(&mut reader, &temp, cancel, on_bytes, capacity);
                let (hash, bytes) = match result {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = std::fs::remove_file(&temp);
                        return Err(e);
                    }
                };
                // Verify the temp on disk before replacing the original.
                let verify = (|| -> Result<(), CloudError> {
                    let mut f = std::fs::File::open(&temp)?;
                    let (h, n) = hash_reader_with_capacity(
                        &mut f,
                        &|| cancel.load(Ordering::Relaxed),
                        capacity,
                    )
                    .map_err(CloudError::io)?;
                    if h != hash || n != bytes {
                        return Err(CloudError::new("verify_failed", "temp file hash mismatch"));
                    }
                    Ok(())
                })();
                if let Err(e) = verify {
                    let _ = std::fs::remove_file(&temp);
                    return Err(if cancel.load(Ordering::Relaxed) { CloudError::cancelled() } else { e });
                }
                // Atomic replace on POSIX/Android filesystems.
                std::fs::rename(&temp, &dest).map_err(|e| {
                    let _ = std::fs::remove_file(&temp);
                    CloudError::io(e)
                })?;
                let mtime = std::fs::metadata(&dest)
                    .map(|m| crate::files::modified_unix_of(&m))
                    .unwrap_or(0);
                Ok((hash, bytes, mtime))
            }
            Backend::Saf { tree_uri, doc_ids, parents, buffer_bytes, .. } => {
                let capacity = *buffer_bytes;
                copy_to_saf(tree_uri, doc_ids, parents, &mut reader, dest_rel, cancel, on_bytes, capacity)
            }
        }
    }
}

fn validate_rel(rel: &str) -> Result<(), CloudError> {
    if rel.is_empty() || rel.starts_with('/') {
        return Err(CloudError::new("invalid_name", format!("invalid relative path {rel:?}")));
    }
    for seg in rel.split('/') {
        validate_name(seg).map_err(|e| CloudError::new(e.code(), format!("invalid name {seg:?}")))?;
    }
    Ok(())
}

pub fn split_rel(rel: &str) -> (String, String) {
    match rel.rsplit_once('/') {
        Some((dir, name)) => (dir.to_string(), name.to_string()),
        None => (String::new(), rel.to_string()),
    }
}

fn part_path(dest: &std::path::Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(PART_SUFFIX);
    dest.with_file_name(name)
}

fn stream_copy_hash(
    reader: &mut dyn Read,
    writer: &mut dyn Write,
    cancel: &AtomicBool,
    on_bytes: &dyn Fn(u64),
    capacity: usize,
) -> Result<(String, u64), CloudError> {
    let mut hasher = Sha256::new();
    // Allocated once, reused for every chunk of this file.
    let mut buf = vec![0u8; capacity.max(1024)];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CloudError::cancelled());
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        total += n as u64;
        on_bytes(total);
    }
    writer.flush()?;
    Ok((hasher.finalize_hex(), total))
}

fn stream_to_temp_path(
    reader: &mut dyn Read,
    temp: &std::path::Path,
    cancel: &AtomicBool,
    on_bytes: &dyn Fn(u64),
    capacity: usize,
) -> Result<(String, u64), CloudError> {
    let _ = std::fs::remove_file(temp); // stale temp from a killed run
    let mut file = std::fs::File::create(temp)?;
    let out = stream_copy_hash(reader, &mut file, cancel, on_bytes, capacity)?;
    file.sync_all()?;
    Ok(out)
}

fn scan_path(root: &std::path::Path) -> Scan {
    let mut scan = Scan::default();
    let mut stack: Vec<(PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut sorted: Vec<_> = entries.flatten().collect();
        sorted.sort_by_key(|e| e.file_name());
        for entry in sorted {
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str().map(|s| s.to_string()) else {
                scan.invalid.push(format!("{prefix}<non-utf8>"));
                continue;
            };
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                scan.invalid.push(rel); // never follow symlinks out of the root
                continue;
            }
            if ft.is_dir() {
                if validate_name(&name).is_err() {
                    scan.invalid.push(rel);
                    continue;
                }
                if depth + 1 > MAX_SCAN_DEPTH {
                    scan.truncated = true;
                    continue;
                }
                stack.push((entry.path(), rel, depth + 1));
            } else if ft.is_file() {
                if name.ends_with(PART_SUFFIX) {
                    scan.stale_parts.push(rel);
                    continue;
                }
                if validate_name(&name).is_err() {
                    scan.invalid.push(rel);
                    continue;
                }
                if scan.files.len() >= MAX_SCAN_FILES {
                    scan.truncated = true;
                    continue;
                }
                if let Ok(meta) = entry.metadata() {
                    scan.files.insert(
                        rel,
                        FileMeta { size: meta.len(), mtime: crate::files::modified_unix_of(&meta) },
                    );
                }
            }
        }
    }
    scan
}

fn scan_saf(
    tree_uri: &str,
    doc_ids: &mut BTreeMap<String, String>,
    parents: &mut BTreeMap<String, String>,
) -> Result<Scan, CloudError> {
    doc_ids.clear();
    parents.clear();
    let mut scan = Scan::default();
    // (parent_doc_id, rel_prefix, depth)
    let mut stack: Vec<(String, String, usize)> = vec![(String::new(), String::new(), 0)];
    while let Some((parent_doc, prefix, depth)) = stack.pop() {
        let children = saf::list_children(tree_uri, &parent_doc)?;
        for child in children {
            let rel = if prefix.is_empty() {
                child.name.clone()
            } else {
                format!("{prefix}/{}", child.name)
            };
            if validate_name(&child.name).is_err() {
                scan.invalid.push(rel);
                continue;
            }
            doc_ids.insert(rel.clone(), child.doc_id.clone());
            parents.insert(rel.clone(), parent_doc.clone());
            if child.mime == SAF_DIR_MIME {
                if depth + 1 > MAX_SCAN_DEPTH {
                    scan.truncated = true;
                    continue;
                }
                stack.push((child.doc_id, rel, depth + 1));
            } else if child.name.ends_with(PART_SUFFIX) {
                scan.stale_parts.push(rel);
            } else {
                if scan.files.len() >= MAX_SCAN_FILES {
                    scan.truncated = true;
                    continue;
                }
                scan.files.insert(rel, FileMeta { size: child.size, mtime: child.modified_unix });
            }
        }
    }
    Ok(scan)
}

/// Ensure a SAF directory chain exists; returns its documentId
/// ("" for the tree root). Created dirs are recorded in the maps.
fn ensure_saf_dir(
    tree_uri: &str,
    doc_ids: &mut BTreeMap<String, String>,
    parents: &mut BTreeMap<String, String>,
    dir_rel: &str,
) -> Result<String, CloudError> {
    if dir_rel.is_empty() {
        return Ok(String::new());
    }
    if let Some(id) = doc_ids.get(dir_rel) {
        return Ok(id.clone());
    }
    let (parent_rel, name) = split_rel(dir_rel);
    let parent_doc = ensure_saf_dir(tree_uri, doc_ids, parents, &parent_rel)?;
    let (doc_id, _actual) = saf::create_document(tree_uri, &parent_doc, SAF_DIR_MIME, &name)?;
    doc_ids.insert(dir_rel.to_string(), doc_id.clone());
    parents.insert(dir_rel.to_string(), parent_doc);
    Ok(doc_id)
}

fn copy_to_saf(
    tree_uri: &str,
    doc_ids: &mut BTreeMap<String, String>,
    parents: &mut BTreeMap<String, String>,
    reader: &mut dyn Read,
    dest_rel: &str,
    cancel: &AtomicBool,
    on_bytes: &dyn Fn(u64),
    capacity: usize,
) -> Result<(String, u64, i64), CloudError> {
    let (dir_rel, name) = split_rel(dest_rel);
    let parent_doc = ensure_saf_dir(tree_uri, doc_ids, parents, &dir_rel)?;
    let temp_rel = format!("{dest_rel}{PART_SUFFIX}");
    if let Some(stale) = doc_ids.remove(&temp_rel) {
        let _ = saf::delete_document(tree_uri, &stale);
        parents.remove(&temp_rel);
    }
    let temp_name = format!("{name}{PART_SUFFIX}");
    let (temp_doc, _actual) =
        saf::create_document(tree_uri, &parent_doc, "application/octet-stream", &temp_name)?;
    let cleanup = |doc_ids: &mut BTreeMap<String, String>, parents: &mut BTreeMap<String, String>| {
        let _ = saf::delete_document(tree_uri, &temp_doc);
        doc_ids.remove(&temp_rel);
        parents.remove(&temp_rel);
    };
    let (hash, bytes) = {
        let mut writer = match saf::open_write(tree_uri, &temp_doc, true) {
            Ok(w) => w,
            Err(e) => {
                cleanup(doc_ids, parents);
                return Err(e.into());
            }
        };
        match stream_copy_hash(reader, &mut writer, cancel, on_bytes, capacity) {
            Ok(v) => v,
            Err(e) => {
                drop(writer);
                cleanup(doc_ids, parents);
                return Err(e);
            }
        }
    };
    // Verify the temp document before touching the original.
    let verified = (|| -> Result<(), CloudError> {
        let mut f = saf::open_read(tree_uri, &temp_doc)?;
        let (h, n) =
            hash_reader_with_capacity(&mut f, &|| cancel.load(Ordering::Relaxed), capacity)
                .map_err(CloudError::io)?;
        if h != hash || n != bytes {
            return Err(CloudError::new("verify_failed", "SAF temp document hash mismatch"));
        }
        Ok(())
    })();
    if let Err(e) = verified {
        cleanup(doc_ids, parents);
        return Err(if cancel.load(Ordering::Relaxed) { CloudError::cancelled() } else { e });
    }
    // Swap: original -> .nodeva-old backup, temp -> final, drop backup.
    // If the temp rename fails we rename the backup back, so the
    // original survives every failure except a provider that refuses
    // both renames (then we fall back to copy-into-final below).
    let existing = doc_ids.get(dest_rel).cloned();
    let mut backup_doc: Option<String> = None;
    if let Some(existing_doc) = &existing {
        let old_rel = format!("{dest_rel}.nodeva-old");
        if let Some(stale_old) = doc_ids.remove(&old_rel) {
            let _ = saf::delete_document(tree_uri, &stale_old);
            parents.remove(&old_rel);
        }
        match saf::rename_document(tree_uri, existing_doc, &format!("{name}.nodeva-old")) {
            Ok(id) => backup_doc = Some(id),
            Err(_) => {
                // Provider cannot rename: verified temp exists, so it is
                // now safe to delete the original and rename/copy temp.
                saf::delete_document(tree_uri, existing_doc)?;
            }
        }
    }
    let final_doc = match saf::rename_document(tree_uri, &temp_doc, &name) {
        Ok(id) => id,
        Err(rename_err) => {
            // Fallback: create the final document and stream the
            // verified temp into it, re-verify, then drop temp/backup.
            let created = saf::create_document(tree_uri, &parent_doc, "application/octet-stream", &name);
            match created {
                Ok((final_doc, _)) => {
                    let copied = (|| -> Result<(), CloudError> {
                        let mut src = saf::open_read(tree_uri, &temp_doc)?;
                        let mut dst = saf::open_write(tree_uri, &final_doc, true)?;
                        let (h, n) = stream_copy_hash(&mut src, &mut dst, cancel, &|_| {}, capacity)?;
                        if h != hash || n != bytes {
                            return Err(CloudError::new("verify_failed", "SAF fallback copy mismatch"));
                        }
                        Ok(())
                    })();
                    if let Err(e) = copied {
                        let _ = saf::delete_document(tree_uri, &final_doc);
                        if let Some(backup) = &backup_doc {
                            let _ = saf::rename_document(tree_uri, backup, &name);
                        }
                        cleanup(doc_ids, parents);
                        return Err(e);
                    }
                    let _ = saf::delete_document(tree_uri, &temp_doc);
                    final_doc
                }
                Err(_) => {
                    if let Some(backup) = &backup_doc {
                        let _ = saf::rename_document(tree_uri, backup, &name);
                    }
                    cleanup(doc_ids, parents);
                    return Err(rename_err.into());
                }
            }
        }
    };
    if let Some(backup) = backup_doc {
        let _ = saf::delete_document(tree_uri, &backup);
    }
    doc_ids.insert(dest_rel.to_string(), final_doc.clone());
    parents.insert(dest_rel.to_string(), parent_doc);
    let mtime = saf::stat(tree_uri, &final_doc).map(|e| e.modified_unix).unwrap_or(0);
    Ok((hash, bytes, mtime))
}

#[cfg(unix)]
fn available_space_path(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs with a valid NUL-terminated path and a zeroed
    // out-struct; fields read only on success.
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c_path.as_ptr(), &mut stat) != 0 {
            return None;
        }
        Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    }
}

#[cfg(not(unix))]
fn available_space_path(_path: &std::path::Path) -> Option<u64> {
    None
}
