//! Per-service configuration snapshots exposed in the services API.
//! Only non-secret settings: paths the admin already configured, counts
//! and toggles. Never password hashes, tokens or tree URIs beyond what
//! the admin supplied for that service (site/media root ids + names).

use crate::config::Config;
use serde_json::{json, Value};

pub fn config_for(config: &Config, service_id: &str) -> Value {
    match service_id {
        "file_server" => json!({
            "read_only": config.read_only,
            "roots": config.effective_roots().iter().map(|r| json!({
                "id": r.id, "name": r.name, "kind": r.kind.as_str(),
                "read_only": r.effective_read_only(config.read_only),
            })).collect::<Vec<_>>(),
            "max_concurrent_transfers": config.max_concurrent_transfers,
        }),
        "websites" => json!({
            "sites_configured": config.websites.len(),
            "note": "runtime CRUD is not persisted by the engine; Android persistence is the restart source",
        }),
        "media" => json!({
            "roots": config.effective_media_roots().iter().map(|r| json!({
                "id": r.id, "name": r.name, "kind": r.kind.as_str(),
            })).collect::<Vec<_>>(),
            "thumbnails_enabled": config.media.thumbnails_enabled,
            "thumbnail_cache_max_items": config.media.thumbnail_cache_max_items,
            "thumbnail_cache_max_bytes": config.media.thumbnail_cache_max_bytes,
            "thumbnail_generation": "unavailable (no image decoder bundled); cache structure is bounded and ready",
        }),
        "api" => json!({
            "version": "v1",
            "note": "stopping api gates /api/v1/* except services control, health and auth session/login",
        }),
        "cloud" => json!({
            "pairs_configured": config.cloud.sync_pairs.len(),
            "network_state": config.cloud.network_state,
            "note": "pair CRUD persists in <data_dir>/cloud/state.json; config sync_pairs only seed first run",
        }),
        "dashboard" => json!({ "path": "/" }),
        _ => json!({}),
    }
}
