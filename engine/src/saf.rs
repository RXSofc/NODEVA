//! Android Storage Access Framework (SAF) roots (Phase 2).
//!
//! Rust never touches SAF directly: every operation is a callback into
//! the Kotlin class `com.nodeva.app.SafBridge` static methods, which wrap
//! `DocumentsContract` / `ContentResolver`. The bridge is registered in
//! `nativeStart` (see jni_bridge.rs) where the app classloader is active.
//!
//! Kotlin contract (all return JSON strings except the fd openers):
//! - `listChildren(treeUri, parentDocId) -> {ok, entries:[{doc_id,name,mime,size,modified_unix,flags}]}` | `{ok:false,code,message}`
//! - `stat(treeUri, docId) -> {ok, entry:{doc_id,name,mime,size,modified_unix,flags}}`
//!   (a flat `{ok, doc_id, name, ...}` shape is also accepted)
//! - `openRead(treeUri, docId) -> Int` fd (`ParcelFileDescriptor.detachFd()`;
//!   Rust owns the fd and closes it via `File::from_raw_fd`), -1 on failure
//! - `openWrite(treeUri, docId, truncate) -> Int` fd, -1 on failure
//! - `createDocument(treeUri, parentDocId, mime, name) -> {ok, doc_id, name}`
//!   (provider may change the name; the returned name/doc_id are truth)
//! - `deleteDocument(treeUri, docId) -> {ok}` | `{ok:false,code,message}`
//! - `renameDocument(treeUri, docId, name) -> {ok, doc_id}` (doc_id may change)
//! - `moveDocument(treeUri, docId, fromParentDocId, toParentDocId) -> {ok, doc_id?}`
//! - `copyDocument(treeUri, docId, toParentDocId) -> {ok, doc_id?}`
//!
//! An empty docId (`""`) means the tree root document; Kotlin resolves it
//! via `DocumentsContract.getTreeDocumentId(treeUri)`.
//!
//! On non-Android builds every call fails gracefully with
//! `root_unavailable`, so SAF roots can exist in config on the dev VM
//! without breaking the server.

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct SafEntry {
    pub doc_id: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub modified_unix: i64,
    /// Provider flags as returned by Kotlin (int bitmask, array of names,
    /// or object of booleans). Interpreted leniently in api.rs.
    pub flags: Value,
}

#[derive(Debug, Clone)]
pub struct SafError {
    pub code: String,
    pub message: String,
}

impl SafError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        SafError { code: code.to_string(), message: message.into() }
    }
    pub fn unavailable() -> Self {
        SafError::new(
            "root_unavailable",
            "SAF root is not available (bridge not registered or permission revoked)",
        )
    }
}

/// Is the SAF bridge usable right now? False on non-Android and when
/// `SafBridge` could not be resolved at `nativeStart`.
pub fn available() -> bool {
    #[cfg(target_os = "android")]
    {
        crate::jni_bridge::saf_bridge_registered()
    }
    #[cfg(not(target_os = "android"))]
    {
        false
    }
}

fn parse_ok(json: &str) -> Result<Value, SafError> {
    let value: Value = serde_json::from_str(json)
        .map_err(|e| SafError::new("saf_error", format!("invalid SafBridge JSON: {e}")))?;
    if value.get("ok").and_then(|v| v.as_bool()) == Some(false) {
        let code = value
            .get("code")
            .and_then(|v| v.as_str())
            .filter(|c| !c.is_empty() && c.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
            .unwrap_or("saf_error")
            .to_string();
        let message = value
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("SAF operation failed")
            .to_string();
        return Err(SafError { code, message });
    }
    Ok(value)
}

fn entry_from_value(v: &Value) -> Option<SafEntry> {
    Some(SafEntry {
        doc_id: v.get("doc_id")?.as_str()?.to_string(),
        name: v.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(),
        mime: v
            .get("mime")
            .and_then(|m| m.as_str())
            .unwrap_or("application/octet-stream")
            .to_string(),
        size: v.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
        modified_unix: v.get("modified_unix").and_then(|m| m.as_i64()).unwrap_or(0),
        flags: v.get("flags").cloned().unwrap_or(Value::Null),
    })
}

// The call_* helpers are the only platform-specific part. On Android they
// cross JNI; elsewhere they report root_unavailable.

#[cfg(target_os = "android")]
fn call_string(method: &str, sig: &str, args: &[crate::jni_bridge::SafArg]) -> Result<String, SafError> {
    crate::jni_bridge::saf_call_string(method, sig, args)
        .map_err(|(code, message)| SafError { code, message })
}

#[cfg(not(target_os = "android"))]
fn call_string(_method: &str, _sig: &str, _args: &[()]) -> Result<String, SafError> {
    Err(SafError::unavailable())
}

#[cfg(target_os = "android")]
fn call_fd(method: &str, sig: &str, args: &[crate::jni_bridge::SafArg]) -> Result<std::fs::File, SafError> {
    let fd = crate::jni_bridge::saf_call_int(method, sig, args)
        .map_err(|(code, message)| SafError { code, message })?;
    if fd < 0 {
        return Err(SafError::new("saf_error", format!("{method} failed to open document")));
    }
    // SAFETY: Kotlin returns ParcelFileDescriptor.detachFd(), transferring
    // sole ownership of this fd to Rust. Wrapping it in File makes Rust
    // responsible for closing it exactly once (drop = close), including
    // on cancel/error paths.
    use std::os::unix::io::FromRawFd;
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(not(target_os = "android"))]
fn call_fd(_method: &str, _sig: &str, _args: &[()]) -> Result<std::fs::File, SafError> {
    Err(SafError::unavailable())
}

// Argument list shim so the public functions below compile identically
// on both platforms.
#[cfg(target_os = "android")]
macro_rules! sargs {
    ($($a:expr),*) => { &[$(crate::jni_bridge::SafArg::from($a)),*] };
}
#[cfg(not(target_os = "android"))]
macro_rules! sargs {
    ($($a:expr),*) => { &[$( { let _ = $a; () } ),*] };
}

const SIG_SS: &str = "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
const SIG_SSS: &str = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
const SIG_SSSS: &str =
    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";

pub fn list_children(tree_uri: &str, parent_doc_id: &str) -> Result<Vec<SafEntry>, SafError> {
    let json = call_string("listChildren", SIG_SS, sargs!(tree_uri, parent_doc_id))?;
    let value = parse_ok(&json)?;
    let entries = value
        .get("entries")
        .and_then(|e| e.as_array())
        .ok_or_else(|| SafError::new("saf_error", "listChildren response has no entries"))?;
    Ok(entries.iter().filter_map(entry_from_value).collect())
}

pub fn stat(tree_uri: &str, doc_id: &str) -> Result<SafEntry, SafError> {
    let json = call_string("stat", SIG_SS, sargs!(tree_uri, doc_id))?;
    let value = parse_ok(&json)?;
    let inner = value.get("entry").unwrap_or(&value);
    entry_from_value(inner)
        .ok_or_else(|| SafError::new("saf_error", "stat response has no entry"))
}

/// Open a document for reading. The returned File owns the detached fd;
/// seeking works when the provider's fd is seekable (regular files),
/// which is what makes HTTP Range possible for SAF downloads.
pub fn open_read(tree_uri: &str, doc_id: &str) -> Result<std::fs::File, SafError> {
    call_fd(
        "openRead",
        "(Ljava/lang/String;Ljava/lang/String;)I",
        sargs!(tree_uri, doc_id),
    )
}

pub fn open_write(tree_uri: &str, doc_id: &str, truncate: bool) -> Result<std::fs::File, SafError> {
    call_fd(
        "openWrite",
        "(Ljava/lang/String;Ljava/lang/String;Z)I",
        sargs!(tree_uri, doc_id, truncate),
    )
}

/// Create a document. Returns `(doc_id, actual_name)`; providers may
/// rename on collision, so callers must use the returned values.
pub fn create_document(
    tree_uri: &str,
    parent_doc_id: &str,
    mime: &str,
    name: &str,
) -> Result<(String, String), SafError> {
    let json = call_string("createDocument", SIG_SSSS, sargs!(tree_uri, parent_doc_id, mime, name))?;
    let value = parse_ok(&json)?;
    let doc_id = value
        .get("doc_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| SafError::new("saf_error", "createDocument response has no doc_id"))?
        .to_string();
    let actual_name = value
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(name)
        .to_string();
    Ok((doc_id, actual_name))
}

pub fn delete_document(tree_uri: &str, doc_id: &str) -> Result<(), SafError> {
    let json = call_string("deleteDocument", SIG_SS, sargs!(tree_uri, doc_id))?;
    parse_ok(&json)?;
    Ok(())
}

/// Rename; returns the (possibly new) doc_id.
pub fn rename_document(tree_uri: &str, doc_id: &str, name: &str) -> Result<String, SafError> {
    let json = call_string("renameDocument", SIG_SSS, sargs!(tree_uri, doc_id, name))?;
    let value = parse_ok(&json)?;
    Ok(value
        .get("doc_id")
        .and_then(|v| v.as_str())
        .unwrap_or(doc_id)
        .to_string())
}

/// Move within one tree. `from_parent_doc_id` may be "" when the engine
/// does not know the source parent (opaque ids carry only the documentId);
/// Kotlin should resolve the parent or fall back to the tree root.
pub fn move_document(
    tree_uri: &str,
    doc_id: &str,
    from_parent_doc_id: &str,
    to_parent_doc_id: &str,
) -> Result<Option<String>, SafError> {
    let json = call_string(
        "moveDocument",
        SIG_SSSS,
        sargs!(tree_uri, doc_id, from_parent_doc_id, to_parent_doc_id),
    )?;
    let value = parse_ok(&json)?;
    Ok(value.get("doc_id").and_then(|v| v.as_str()).map(|s| s.to_string()))
}

pub fn copy_document(
    tree_uri: &str,
    doc_id: &str,
    to_parent_doc_id: &str,
) -> Result<Option<String>, SafError> {
    let json = call_string("copyDocument", SIG_SSS, sargs!(tree_uri, doc_id, to_parent_doc_id))?;
    let value = parse_ok(&json)?;
    Ok(value.get("doc_id").and_then(|v| v.as_str()).map(|s| s.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ok_and_errors() {
        assert!(parse_ok(r#"{"ok":true,"entries":[]}"#).is_ok());
        let err = parse_ok(r#"{"ok":false,"code":"not_found","message":"gone"}"#).unwrap_err();
        assert_eq!(err.code, "not_found");
        assert_eq!(err.message, "gone");
        let err = parse_ok(r#"{"ok":false,"code":"Weird Code!","message":"x"}"#).unwrap_err();
        assert_eq!(err.code, "saf_error", "non-snake_case codes are normalised");
        assert!(parse_ok("not json").is_err());
    }

    #[test]
    fn entry_parsing_lenient() {
        let v: Value = serde_json::from_str(
            r#"{"doc_id":"primary:Download/a.txt","name":"a.txt","mime":"text/plain","size":12,"modified_unix":99,"flags":14}"#,
        )
        .unwrap();
        let e = entry_from_value(&v).unwrap();
        assert_eq!(e.size, 12);
        assert_eq!(e.modified_unix, 99);
        assert!(entry_from_value(&serde_json::json!({"name":"x"})).is_none());
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn non_android_saf_is_gracefully_unavailable() {
        assert!(!available());
        assert_eq!(list_children("content://x", "").unwrap_err().code, "root_unavailable");
        assert_eq!(open_read("content://x", "doc").unwrap_err().code, "root_unavailable");
    }
}
