//! Phase 6 backup/restore of the engine configuration.
//!
//! `GET /api/v1/backup/export` (auth) returns a versioned envelope:
//! ```json
//! {"format":"nodeva-backup","version":1,"exported_at":<unix>,
//!  "engine_version":"1.0.0-rc.1","pending_restart":false,
//!  "config":{ ...sanitized config... },
//!  "service_states":[{"id":"api","enabled":true,"status":"running"}]}
//! ```
//! Sanitized = `admin_password_hash` and any other secret-shaped key
//! (password/secret/token/private_key/*_hash) is stripped recursively;
//! the export never contains credential material. Runtime state wins
//! over the startup config where the engine mutates it live: websites
//! (CRUD list), sync pairs (cloud manager), service enablement. If a
//! previous import left a pending-restart config, that is the base
//! (so export -> import -> export round-trips).
//!
//! `POST /api/v1/backup/import` (auth + CSRF via middleware):
//! validates the envelope, schema and full semantics
//! (`Config::validate` against the *preserved* existing password
//! hash — an imported hash is ignored, never applied) before touching
//! anything. Runtime-mutable parts apply immediately (websites,
//! service start/stop, sync-pair set) with snapshot rollback on any
//! failure; static fields (ports, roots, TLS, limits, perf, ...) are
//! stored as the pending config and reported in `pending_restart`,
//! with `restart_required: true`. The Android shell persists the
//! pending config (via export) as the next start's config.

use crate::api::{err, read_json_limited};
use crate::config::Config;
use crate::state::{normalize_websites, SharedState};
use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use serde_json::{json, Value};

pub const BACKUP_FORMAT: &str = "nodeva-backup";
pub const BACKUP_VERSION: u64 = 1;
/// Import bodies carry a whole config (64 roots/sites/pairs max);
/// 1 MiB is generous and still a hard cap.
const MAX_IMPORT_BYTES: usize = 1024 * 1024;

const SERVICE_IDS: [&str; 6] = ["file_server", "websites", "media", "api", "dashboard", "cloud"];

fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k == "admin_password_hash"
        || k.contains("password")
        || k.contains("secret")
        || k.contains("private_key")
        || k.ends_with("_token")
        || k == "token"
        || k.ends_with("_hash")
}

/// Recursively strip secret-shaped keys; returns the stripped paths.
fn strip_secrets(value: &mut Value, path: &str, stripped: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                let child_path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                if is_secret_key(&key) {
                    map.remove(&key);
                    stripped.push(child_path);
                } else if let Some(child) = map.get_mut(&key) {
                    strip_secrets(child, &child_path, stripped);
                }
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter_mut().enumerate() {
                strip_secrets(item, &format!("{path}[{i}]"), stripped);
            }
        }
        _ => {}
    }
}

/// The config export/import operates on: pending-restart config when
/// present, else the running config; websites + sync pairs always
/// refreshed from live runtime state.
fn effective_config(state: &SharedState) -> (Config, bool) {
    let pending = state.pending_config.lock().ok().and_then(|p| p.clone());
    let (mut cfg, is_pending) = match pending {
        Some(p) => (p, true),
        None => (state.config.clone(), false),
    };
    cfg.websites = state.websites_snapshot();
    cfg.cloud.sync_pairs = state.cloud.pairs();
    (cfg, is_pending)
}

pub async fn backup_export(State(state): State<SharedState>) -> Response {
    let (cfg, pending_restart) = effective_config(&state);
    let mut config_json = match serde_json::to_value(&cfg) {
        Ok(v) => v,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error"),
    };
    let mut stripped = Vec::new();
    strip_secrets(&mut config_json, "", &mut stripped);
    let service_states: Vec<Value> = state
        .services
        .list()
        .iter()
        .map(|s| {
            json!({
                "id": s["id"],
                "enabled": s["enabled"],
                "status": s["status"],
            })
        })
        .collect();
    state.log("info", "backup", "config exported (secrets stripped)");
    Json(json!({
        "format": BACKUP_FORMAT,
        "version": BACKUP_VERSION,
        "exported_at": crate::cloud::now_unix(),
        "engine_version": env!("CARGO_PKG_VERSION"),
        "pending_restart": pending_restart,
        "config": config_json,
        "service_states": service_states,
    }))
    .into_response()
}

fn invalid(message: &str) -> Response {
    err(StatusCode::BAD_REQUEST, "invalid_backup", message)
}

/// Static (restart-only) fields that differ between the running
/// config and the imported one, by JSON key.
fn pending_fields(current: &Config, imported: &Config) -> Vec<&'static str> {
    // Runtime-applied or identity fields are excluded: websites,
    // services (applied via service states), cloud.sync_pairs
    // (applied), admin_password_hash (preserved), admin_username is
    // restart-only (login checks the running config).
    let mut out = Vec::new();
    if current.port != imported.port { out.push("port"); }
    if current.lan_enabled != imported.lan_enabled { out.push("lan_enabled"); }
    if current.tls_enabled != imported.tls_enabled { out.push("tls_enabled"); }
    if current.tls_port != imported.tls_port { out.push("tls_port"); }
    if current.root_dir != imported.root_dir { out.push("root_dir"); }
    if serde_json::to_value(&current.shared_roots).ok()
        != serde_json::to_value(&imported.shared_roots).ok()
    {
        out.push("shared_roots");
    }
    if serde_json::to_value(&current.media_roots).ok()
        != serde_json::to_value(&imported.media_roots).ok()
    {
        out.push("media_roots");
    }
    if current.read_only != imported.read_only { out.push("read_only"); }
    if current.admin_username != imported.admin_username { out.push("admin_username"); }
    if current.max_connections != imported.max_connections { out.push("max_connections"); }
    if current.max_concurrent_transfers != imported.max_concurrent_transfers {
        out.push("max_concurrent_transfers");
    }
    if current.transfer_timeout_secs != imported.transfer_timeout_secs {
        out.push("transfer_timeout_secs");
    }
    if current.session_ttl_secs != imported.session_ttl_secs { out.push("session_ttl_secs"); }
    if current.max_upload_bytes != imported.max_upload_bytes { out.push("max_upload_bytes"); }
    if serde_json::to_value(&current.media).ok() != serde_json::to_value(&imported.media).ok() {
        out.push("media");
    }
    if current.data_dir != imported.data_dir { out.push("data_dir"); }
    if current.thumbnail_cache_dir != imported.thumbnail_cache_dir {
        out.push("thumbnail_cache_dir");
    }
    if current.cloud.require_nonce != imported.cloud.require_nonce {
        out.push("cloud.require_nonce");
    }
    if current.cloud.network_state != imported.cloud.network_state {
        out.push("cloud.network_state");
    }
    if serde_json::to_value(&current.perf).ok() != serde_json::to_value(&imported.perf).ok() {
        out.push("perf");
    }
    out
}

pub async fn backup_import(State(state): State<SharedState>, req: Request) -> Response {
    let body: Value = match read_json_limited(req, MAX_IMPORT_BYTES).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    // ---- envelope + schema validation (nothing applied yet) ----
    let Some(obj) = body.as_object() else {
        return invalid("backup body must be a JSON object");
    };
    if obj.get("format").and_then(|v| v.as_str()) != Some(BACKUP_FORMAT) {
        return invalid("format must be \"nodeva-backup\"");
    }
    if obj.get("version").and_then(|v| v.as_u64()) != Some(BACKUP_VERSION) {
        return invalid("unsupported backup version (expected 1)");
    }
    let Some(config_value) = obj.get("config").cloned() else {
        return invalid("backup has no config object");
    };
    if !config_value.is_object() {
        return invalid("config must be a JSON object");
    }
    // Service states: optional; when present every id must be known
    // and `enabled` a bool. Unknown ids reject the whole import.
    let mut wanted_services: Vec<(&'static str, bool)> = Vec::new();
    if let Some(states) = obj.get("service_states") {
        let Some(list) = states.as_array() else {
            return invalid("service_states must be an array");
        };
        for entry in list {
            let Some(id) = entry.get("id").and_then(|v| v.as_str()) else {
                return invalid("service_states entry missing id");
            };
            let Some(known) = SERVICE_IDS.iter().find(|s| **s == id) else {
                return invalid("service_states contains an unknown service id");
            };
            let Some(enabled) = entry.get("enabled").and_then(|v| v.as_bool()) else {
                return invalid("service_states entry missing boolean enabled");
            };
            wanted_services.push((known, enabled));
        }
    }

    // Strip secrets from the imported config (a hash in the file is
    // ignored, never applied) and inject the existing hash so full
    // semantic validation runs against the credential that stays.
    let mut sanitized = config_value;
    let mut ignored_secret_fields = Vec::new();
    strip_secrets(&mut sanitized, "", &mut ignored_secret_fields);
    if let Value::Object(map) = &mut sanitized {
        map.insert(
            "admin_password_hash".to_string(),
            Value::String(state.config.admin_password_hash.clone()),
        );
    }
    let imported: Config = match serde_json::from_value(sanitized) {
        Ok(c) => c,
        Err(e) => {
            return invalid(&format!("config does not match the schema: {e}"));
        }
    };
    if let Err(e) = imported.validate() {
        return invalid(&format!("config is semantically invalid: {e}"));
    }
    // Sync pairs can only apply live against roots the running engine
    // actually has; pairs referencing imported-only roots wait for
    // the restart (reported, not silently dropped).
    let current_root_ids: Vec<String> =
        state.config.effective_roots().iter().map(|r| r.id.clone()).collect();
    let pairs_apply_live = imported.cloud.sync_pairs.iter().all(|p| {
        current_root_ids.contains(&p.source_root_id)
            && current_root_ids.contains(&p.dest_root_id)
    });

    // ---- snapshot for rollback ----
    let old_websites = state.websites_snapshot();
    let old_pairs = state.cloud.pairs();
    let old_services: Vec<(&'static str, bool)> = SERVICE_IDS
        .iter()
        .map(|id| (*id, state.services.is_running(id)))
        .collect();
    let old_pending = state.pending_config.lock().ok().and_then(|p| p.clone());

    let rollback = |state: &SharedState| {
        if let Ok(mut guard) = state.websites.lock() {
            *guard = old_websites.clone();
        }
        let _ = state.cloud.replace_all_pairs(old_pairs.clone());
        for (id, was_running) in &old_services {
            let _ = state.service_action(id, if *was_running { "start" } else { "stop" });
        }
        if let Ok(mut guard) = state.pending_config.lock() {
            *guard = old_pending.clone();
        }
    };

    // ---- apply runtime-mutable parts ----
    let mut applied: Vec<&str> = Vec::new();
    // Websites (already validated as part of Config::validate).
    match state.websites.lock() {
        Ok(mut guard) => *guard = normalize_websites(imported.websites.clone()),
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "internal error"),
    }
    applied.push("websites");

    // Sync pairs (atomic in the cloud manager; rolls itself back).
    if pairs_apply_live {
        if let Err(e) = state.cloud.replace_all_pairs(imported.cloud.sync_pairs.clone()) {
            rollback(&state);
            return err(
                StatusCode::CONFLICT,
                "import_failed",
                &format!("sync pairs could not be applied ({}); import rolled back", e.code),
            );
        }
        applied.push("sync_pairs");
    }

    // Services: explicit service_states win; otherwise the imported
    // config's service enablement. Start `api` first / stop it last
    // so the management plane never vanishes mid-import.
    let service_plan: Vec<(&'static str, bool)> = if !wanted_services.is_empty() {
        wanted_services
    } else {
        SERVICE_IDS
            .iter()
            .map(|id| (*id, imported.service_enabled(id)))
            .collect()
    };
    let mut ordered = service_plan.clone();
    ordered.sort_by_key(|(id, enabled)| match (*id, *enabled) {
        ("api", true) => 0,
        (_, true) => 1,
        ("api", false) => 3,
        (_, false) => 2,
    });
    for (id, enabled) in &ordered {
        if let Err(e) = state.service_action(id, if *enabled { "start" } else { "stop" }) {
            rollback(&state);
            return err(
                StatusCode::CONFLICT,
                "import_failed",
                &format!("service {id} could not be applied ({e}); import rolled back"),
            );
        }
    }
    applied.push("services");

    // ---- pending static config ----
    let mut pending = pending_fields(&state.config, &imported);
    if !pairs_apply_live && !imported.cloud.sync_pairs.is_empty() {
        pending.push("cloud.sync_pairs");
    }
    let restart_required = !pending.is_empty();
    if restart_required {
        if let Ok(mut guard) = state.pending_config.lock() {
            *guard = Some(imported.clone());
        }
    } else if let Ok(mut guard) = state.pending_config.lock() {
        *guard = None;
    }

    state.log(
        "info",
        "backup",
        format!(
            "config imported (applied={applied:?}, restart_required={restart_required})"
        ),
    );
    Json(json!({
        "ok": true,
        "applied": applied,
        "pending_restart": pending,
        "restart_required": restart_required,
        "password_preserved": true,
        "ignored_secret_fields": ignored_secret_fields,
        "note": if restart_required {
            "static fields apply on next engine restart; persist via GET /api/v1/backup/export"
        } else {
            "fully applied without restart"
        },
    }))
    .into_response()
}

/// Test helper: the sanitized export config for a state, as a string
/// (used to assert no hash leaks). Not part of the HTTP surface.
#[cfg(test)]
pub fn export_config_string(state: &SharedState) -> String {
    let (cfg, _) = effective_config(state);
    let mut v = serde_json::to_value(&cfg).unwrap_or(Value::Null);
    let mut stripped = Vec::new();
    strip_secrets(&mut v, "", &mut stripped);
    v.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_keys_stripped_recursively() {
        let mut v = json!({
            "admin_password_hash": "$argon2id$secret",
            "port": 8787,
            "cloud": {"require_nonce": true, "api_token": "x", "nested": {"client_secret": "y"}},
            "websites": [{"slug": "a", "private_key": "z"}],
        });
        let mut stripped = Vec::new();
        strip_secrets(&mut v, "", &mut stripped);
        let s = v.to_string();
        assert!(!s.contains("argon2id"), "hash gone: {s}");
        assert!(!s.contains("api_token") && !s.contains("client_secret"));
        assert!(!s.contains("private_key"));
        assert_eq!(v["port"], 8787);
        assert_eq!(v["cloud"]["require_nonce"], true);
        assert_eq!(stripped.len(), 4);
    }

    #[test]
    fn secret_key_detection() {
        assert!(is_secret_key("admin_password_hash"));
        assert!(is_secret_key("password"));
        assert!(is_secret_key("refresh_token"));
        assert!(!is_secret_key("port"));
        assert!(!is_secret_key("tls_enabled"));
        assert!(!is_secret_key("tokenizer"));
    }

    #[test]
    fn pending_fields_detect_static_changes_only() {
        let base: Config =
            serde_json::from_str(r#"{"root_dir":"/tmp/x","port":8787}"#).unwrap();
        let same = base.clone();
        assert!(pending_fields(&base, &same).is_empty());
        let mut changed = base.clone();
        changed.port = 9999;
        changed.tls_enabled = true;
        changed.websites = vec![];
        assert_eq!(pending_fields(&base, &changed), ["port", "tls_enabled"]);
    }
}
