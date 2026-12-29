use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Kind of a shared root (Phase 2).
/// - `path`: a plain filesystem directory, sandboxed by canonical-path
///   checks (see files.rs). `path` is set, `tree_uri` is null.
/// - `saf`: an Android Storage Access Framework tree granted by the user.
///   `tree_uri` is the persisted tree URI string; all operations go through
///   the Kotlin `SafBridge` callbacks (see saf.rs / jni_bridge.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RootKind {
    #[default]
    Path,
    Saf,
}

impl RootKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            RootKind::Path => "path",
            RootKind::Saf => "saf",
        }
    }
}

/// One shared root as supplied in the config JSON:
/// `{id, name, kind:"path"|"saf", path, tree_uri, read_only}`.
/// `path`/`tree_uri` are nullable; only the one matching `kind` is used.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedRoot {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: RootKind,
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub tree_uri: Option<String>,
    #[serde(default)]
    pub read_only: bool,
}

impl SharedRoot {
    pub fn is_saf(&self) -> bool {
        self.kind == RootKind::Saf
    }
    /// Effective read-only: global switch OR per-root flag.
    pub fn effective_read_only(&self, global_read_only: bool) -> bool {
        global_read_only || self.read_only
    }
}

/// One service toggle in the Phase 3 `services` config object:
/// `{"enabled": true}`. Absent service entries fall back to the legacy
/// `file_server_enabled` / `api_enabled` fields (or `true`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ServiceToggle {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for ServiceToggle {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Phase 3 service enablement. Every field is optional so old configs
/// (and partial new ones) keep working: `None` = not specified here,
/// resolve via legacy fields / defaults in `Config::service_enabled`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServicesConfig {
    #[serde(default)]
    pub file_server: Option<ServiceToggle>,
    #[serde(default)]
    pub websites: Option<ServiceToggle>,
    #[serde(default)]
    pub media: Option<ServiceToggle>,
    #[serde(default)]
    pub api: Option<ServiceToggle>,
    #[serde(default)]
    pub dashboard: Option<ServiceToggle>,
    /// Phase 4 Personal Cloud (optional service, id "cloud").
    #[serde(default)]
    pub cloud: Option<ServiceToggle>,
}

impl ServicesConfig {
    pub fn get(&self, id: &str) -> Option<ServiceToggle> {
        match id {
            "file_server" => self.file_server,
            "websites" => self.websites,
            "media" => self.media,
            "api" => self.api,
            "dashboard" => self.dashboard,
            "cloud" => self.cloud,
            _ => None,
        }
    }
}

/// One hosted static website (Phase 3). Served at `/sites/{slug}/...`.
/// `kind`/`path`/`tree_uri` mirror `SharedRoot`. Static files only.
/// `public=false` (default) requires the normal session/Bearer auth;
/// `public=true` serves without auth (admin CRUD always requires auth).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebsiteConfig {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: RootKind,
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub tree_uri: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub public: bool,
}

impl WebsiteConfig {
    pub fn is_saf(&self) -> bool {
        self.kind == RootKind::Saf
    }
    /// Validate one site in isolation (uniqueness is checked by caller).
    pub fn validate(&self) -> Result<(), String> {
        if !valid_slug(&self.slug) {
            return Err(format!(
                "invalid slug {:?}: must match [a-z0-9][a-z0-9-]*, max 63 chars, no trailing '-'",
                self.slug
            ));
        }
        if self.id.contains('\n') || self.id.contains('\0') || self.id.len() > 128 {
            return Err(format!("invalid site id {:?}", self.id));
        }
        if self.name.len() > 200
            || self.tree_uri.as_deref().map(|u| u.len() > 4096).unwrap_or(false)
            || self.path.as_ref().map(|p| p.as_os_str().len() > 4096).unwrap_or(false)
        {
            return Err(format!("site {:?} field too long", self.slug));
        }
        match self.kind {
            RootKind::Path => {
                if self.path.as_ref().map(|p| p.as_os_str().is_empty()).unwrap_or(true) {
                    return Err(format!("path site {:?} needs a path", self.slug));
                }
            }
            RootKind::Saf => {
                if self.tree_uri.as_deref().map(|u| u.trim().is_empty()).unwrap_or(true) {
                    return Err(format!("saf site {:?} needs a tree_uri", self.slug));
                }
            }
        }
        Ok(())
    }
}

/// Slug rule shared by config validation and the sites CRUD API.
pub fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 63
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && !slug.contains("--")
        && slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Media library settings (Phase 3). `enabled=false` starts the media
/// service disabled (same effect as `services.media.enabled=false`).
/// Thumbnails are off by default; see media::thumbnails for why
/// generation itself is currently unavailable (no heavy image crate).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub thumbnails_enabled: bool,
    #[serde(default = "default_thumb_items")]
    pub thumbnail_cache_max_items: usize,
    #[serde(default = "default_thumb_bytes")]
    pub thumbnail_cache_max_bytes: u64,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            thumbnails_enabled: false,
            thumbnail_cache_max_items: default_thumb_items(),
            thumbnail_cache_max_bytes: default_thumb_bytes(),
        }
    }
}

fn default_thumb_items() -> usize { 128 }
fn default_thumb_bytes() -> u64 { 8 * 1024 * 1024 }

/// Server configuration. Supplied by the Android shell (JSON over JNI)
/// or by CLI flags when running the standalone binary for development.
/// No credential is ever hardcoded: `admin_password_hash` is an Argon2id
/// PHC string generated during first-run setup on the device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// TCP port to listen on.
    #[serde(default = "default_port")]
    pub port: u16,
    /// false = bind 127.0.0.1 only (default, safe during setup).
    /// true  = bind 0.0.0.0 for LAN access. Only set after the user
    /// explicitly enables LAN access in the app; auth is always required.
    #[serde(default)]
    pub lan_enabled: bool,
    /// Legacy (Phase 1) single shared directory. Still honoured: when
    /// `shared_roots` is empty this becomes the root with id "shared".
    /// May be empty when `shared_roots` is non-empty.
    #[serde(default)]
    pub root_dir: PathBuf,
    /// Phase 2 multi-root sharing. Empty = fall back to `root_dir`.
    #[serde(default)]
    pub shared_roots: Vec<SharedRoot>,
    /// Max simultaneous upload/download/copy transfers (semaphore).
    /// Excess transfer requests get 503 `transfer_limit`.
    #[serde(default = "default_max_transfers")]
    pub max_concurrent_transfers: usize,
    /// Idle timeout per upload chunk, seconds. A stalled upload that
    /// delivers no chunk for this long is aborted and its `.part`
    /// (or partially written SAF document) is removed. Uploads are
    /// NOT resumable.
    #[serde(default = "default_transfer_timeout")]
    pub transfer_timeout_secs: u64,
    #[serde(default = "default_admin")]
    pub admin_username: String,
    /// Argon2id PHC hash, generated at setup. Empty = login disabled
    /// (server refuses to start in LAN mode without a password).
    #[serde(default)]
    pub admin_password_hash: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default = "default_max_conn")]
    pub max_connections: usize,
    #[serde(default = "default_session_ttl")]
    pub session_ttl_secs: u64,
    /// Hard cap for a single upload, bytes.
    #[serde(default = "default_max_upload")]
    pub max_upload_bytes: u64,
    #[serde(default = "default_true")]
    pub file_server_enabled: bool,
    #[serde(default = "default_true")]
    pub api_enabled: bool,
    /// Phase 3 per-service enablement. When a service is present here it
    /// wins over the legacy `file_server_enabled` / `api_enabled` fields;
    /// when absent those legacy fields (or `true`) decide.
    #[serde(default)]
    pub services: ServicesConfig,
    /// Phase 3 hosted static websites (runtime CRUD mutates a copy;
    /// this config, owned by Android persistence, is the restart source).
    #[serde(default)]
    pub websites: Vec<WebsiteConfig>,
    /// Phase 3 media library roots (same shape as `shared_roots`).
    /// Empty means NO media is exposed: file roots are deliberately not
    /// reused, so enabling media never silently publishes file shares.
    #[serde(default)]
    pub media_roots: Vec<SharedRoot>,
    #[serde(default)]
    pub media: MediaConfig,
    /// Where generated thumbnails would be cached. Android should pass
    /// its app cache dir. Default (absent): a `nodeva-thumbnails` folder
    /// under the OS temp dir — never inside a shared/media root.
    #[serde(default)]
    pub thumbnail_cache_dir: Option<PathBuf>,
    /// Engine data directory (Phase 4 cloud state + manifests).
    /// Android should pass its app-private files dir. Default (absent):
    /// `nodeva-data` under the OS temp dir — fine for dev, NOT durable
    /// on Android, so the shell must set it.
    #[serde(default)]
    pub data_dir: Option<PathBuf>,
    /// Phase 4 Personal Cloud settings + initial sync pairs.
    #[serde(default)]
    pub cloud: crate::cloud::CloudConfig,
    /// Phase 5 performance policy (Lite mode, workers, buffers,
    /// diagnostics, log level). Optional; old configs default safely.
    #[serde(default)]
    pub perf: crate::perf::PerfConfig,
    /// Phase 6 opt-in HTTPS (rustls). Default false: HTTP behaviour is
    /// unchanged. When true a second listener serves the same router
    /// over TLS on `tls_port`, bound exactly like HTTP (loopback, or
    /// 0.0.0.0 when `lan_enabled`). The self-signed certificate is
    /// generated once into `<data_dir>/tls/` (private, 0700/0600 on
    /// Unix) and its SHA-256 fingerprint is exposed in the status API
    /// for out-of-band verification. HTTP stays up alongside it; on a
    /// LAN that means credentials/files can still travel in cleartext
    /// over HTTP — the status API carries that warning explicitly.
    #[serde(default)]
    pub tls_enabled: bool,
    /// TLS listener port. Default 8443 (chosen over port+1 so the
    /// HTTPS URL is stable when the HTTP port changes, and so a
    /// port+1 collision with another service cannot silently move
    /// TLS). Must differ from `port` when TLS is enabled.
    #[serde(default = "default_tls_port")]
    pub tls_port: u16,
}

fn default_port() -> u16 { 8787 }
fn default_admin() -> String { "admin".to_string() }
fn default_max_conn() -> usize { 32 }
fn default_session_ttl() -> u64 { 12 * 3600 }
fn default_max_upload() -> u64 { 2 * 1024 * 1024 * 1024 }
fn default_true() -> bool { true }
fn default_max_transfers() -> usize { 4 }
fn default_transfer_timeout() -> u64 { 120 }
fn default_tls_port() -> u16 { 8443 }

impl Config {
    pub fn bind_addr(&self) -> String {
        if self.lan_enabled {
            format!("0.0.0.0:{}", self.port)
        } else {
            format!("127.0.0.1:{}", self.port)
        }
    }

    /// TLS listener bind address: same interface policy as HTTP.
    pub fn tls_bind_addr(&self) -> String {
        if self.lan_enabled {
            format!("0.0.0.0:{}", self.tls_port)
        } else {
            format!("127.0.0.1:{}", self.tls_port)
        }
    }

    /// The roots actually served. `shared_roots` when non-empty (ids/names
    /// back-filled when blank), otherwise the legacy `root_dir` as a single
    /// path root with id "shared".
    pub fn effective_roots(&self) -> Vec<SharedRoot> {
        if self.shared_roots.is_empty() {
            return vec![SharedRoot {
                id: "shared".to_string(),
                name: "Shared".to_string(),
                kind: RootKind::Path,
                path: Some(self.root_dir.clone()),
                tree_uri: None,
                read_only: false,
            }];
        }
        self.shared_roots
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let mut r = r.clone();
                if r.id.trim().is_empty() {
                    r.id = format!("root{}", i + 1);
                }
                if r.name.trim().is_empty() {
                    r.name = r.id.clone();
                }
                r
            })
            .collect()
    }

    pub fn find_root(&self, id: &str) -> Option<SharedRoot> {
        // Hot path (every file request): clone only the matched root,
        // not the whole effective-roots vec. Back-fill rules match
        // `effective_roots` exactly.
        if self.shared_roots.is_empty() {
            return self.effective_roots().into_iter().find(|r| r.id == id);
        }
        self.shared_roots.iter().enumerate().find_map(|(i, r)| {
            let eff_id = if r.id.trim().is_empty() {
                format!("root{}", i + 1)
            } else {
                r.id.clone()
            };
            if eff_id != id {
                return None;
            }
            let mut r = r.clone();
            r.id = eff_id;
            if r.name.trim().is_empty() {
                r.name = r.id.clone();
            }
            Some(r)
        })
    }

    /// Initial enablement of a Phase 3 service, resolving the new
    /// `services` object against the legacy fields:
    /// `services.<id>` when present, else `file_server_enabled` /
    /// `api_enabled` for those two, `media.enabled` for media, else true.
    pub fn service_enabled(&self, id: &str) -> bool {
        if let Some(toggle) = self.services.get(id) {
            return toggle.enabled;
        }
        match id {
            "file_server" => self.file_server_enabled,
            "api" => self.api_enabled,
            "media" => self.media.enabled,
            _ => true,
        }
    }

    /// Media roots with ids/names back-filled. Empty stays empty
    /// (no fallback to file roots, by design).
    pub fn effective_media_roots(&self) -> Vec<SharedRoot> {
        self.media_roots
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let mut r = r.clone();
                if r.id.trim().is_empty() {
                    r.id = format!("media{}", i + 1);
                }
                if r.name.trim().is_empty() {
                    r.name = r.id.clone();
                }
                r
            })
            .collect()
    }

    pub fn find_media_root(&self, id: &str) -> Option<SharedRoot> {
        self.media_roots.iter().enumerate().find_map(|(i, r)| {
            let eff_id = if r.id.trim().is_empty() {
                format!("media{}", i + 1)
            } else {
                r.id.clone()
            };
            if eff_id != id {
                return None;
            }
            let mut r = r.clone();
            r.id = eff_id;
            if r.name.trim().is_empty() {
                r.name = r.id.clone();
            }
            Some(r)
        })
    }

    /// Thumbnail cache directory actually used (see field docs).
    pub fn data_dir_path(&self) -> PathBuf {
        self.data_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("nodeva-data"))
    }

    pub fn thumbnail_cache_path(&self) -> PathBuf {
        self.thumbnail_cache_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("nodeva-thumbnails"))
    }

    pub fn validate(&self) -> Result<(), String> {
        self.perf.validate()?;
        if self.port < 1024 {
            return Err("port must be >= 1024 (unprivileged)".into());
        }
        if self.lan_enabled && self.admin_password_hash.is_empty() {
            return Err("LAN access requires an admin password; refusing to expose an unauthenticated file server".into());
        }
        if self.max_connections == 0 || self.max_connections > 256 {
            return Err("max_connections must be 1..=256".into());
        }
        if self.max_concurrent_transfers == 0 || self.max_concurrent_transfers > 32 {
            return Err("max_concurrent_transfers must be 1..=32".into());
        }
        if self.transfer_timeout_secs == 0 || self.transfer_timeout_secs > 3600 {
            return Err("transfer_timeout_secs must be 1..=3600".into());
        }
        // Phase 6 audit: fields that were previously unbounded. A
        // session TTL of 0 / centuries, a 0-byte or exabyte upload cap,
        // an empty/control-char admin name, or a TLS port colliding
        // with HTTP are config errors, not runtime surprises. Bounds
        // are generous so every sane Phase 1-5 config still validates.
        if self.tls_enabled {
            if self.tls_port < 1024 {
                return Err("tls_port must be >= 1024 (unprivileged)".into());
            }
            if self.tls_port == self.port {
                return Err("tls_port must differ from port".into());
            }
            if self.lan_enabled && self.admin_password_hash.is_empty() {
                return Err("LAN access requires an admin password; refusing to expose an unauthenticated file server".into());
            }
        }
        if !(60..=30 * 24 * 3600).contains(&self.session_ttl_secs) {
            return Err("session_ttl_secs must be 60..=2592000 (30 days)".into());
        }
        if self.max_upload_bytes == 0 || self.max_upload_bytes > 1024 * 1024 * 1024 * 1024 {
            return Err("max_upload_bytes must be 1..=1099511627776 (1 TiB)".into());
        }
        if self.admin_username.trim().is_empty()
            || self.admin_username.len() > 64
            || self.admin_username.chars().any(|c| c.is_control())
        {
            return Err("admin_username must be 1..=64 chars, no control characters".into());
        }
        if !self.admin_password_hash.is_empty()
            && !self.admin_password_hash.starts_with("$argon2id$")
        {
            return Err("admin_password_hash must be an Argon2id PHC string or empty".into());
        }
        if self.shared_roots.len() > 64 {
            return Err("at most 64 shared_roots".into());
        }
        for root in self.shared_roots.iter().chain(self.media_roots.iter()) {
            if root.id.len() > 128 || root.name.len() > 200 {
                return Err("root id/name too long (max 128/200 chars)".into());
            }
            if root.tree_uri.as_deref().map(|u| u.len() > 4096).unwrap_or(false) {
                return Err("tree_uri too long (max 4096 chars)".into());
            }
            if root
                .path
                .as_ref()
                .map(|p| p.as_os_str().len() > 4096)
                .unwrap_or(false)
            {
                return Err("root path too long (max 4096 bytes)".into());
            }
        }
        if self.shared_roots.is_empty() && self.root_dir.as_os_str().is_empty() {
            return Err("root_dir is required when shared_roots is empty".into());
        }
        let mut seen = std::collections::HashSet::new();
        for root in self.effective_roots() {
            // Root ids are embedded in opaque file ids separated by '\n',
            // so they must never contain a newline (or be blank).
            if root.id.contains('\n') || root.id.contains('\0') {
                return Err(format!("invalid root id {:?}", root.id));
            }
            if !seen.insert(root.id.clone()) {
                return Err(format!("duplicate root id {:?}", root.id));
            }
            match root.kind {
                RootKind::Path => {
                    if root.path.as_ref().map(|p| p.as_os_str().is_empty()).unwrap_or(true) {
                        return Err(format!("path root {:?} needs a path", root.id));
                    }
                }
                RootKind::Saf => {
                    if root.tree_uri.as_deref().map(|u| u.trim().is_empty()).unwrap_or(true) {
                        return Err(format!("saf root {:?} needs a tree_uri", root.id));
                    }
                }
            }
        }
        // Phase 3: websites.
        if self.websites.len() > 64 {
            return Err("at most 64 websites".into());
        }
        let mut site_ids = std::collections::HashSet::new();
        let mut slugs = std::collections::HashSet::new();
        for site in &self.websites {
            site.validate()?;
            if !site.id.trim().is_empty() && !site_ids.insert(site.id.clone()) {
                return Err(format!("duplicate site id {:?}", site.id));
            }
            if !slugs.insert(site.slug.clone()) {
                return Err(format!("duplicate site slug {:?}", site.slug));
            }
        }
        // Phase 3: media roots (ids unique within media roots; the media
        // id namespace is separate from file roots).
        if self.media_roots.len() > 64 {
            return Err("at most 64 media_roots".into());
        }
        let mut media_ids = std::collections::HashSet::new();
        for root in self.effective_media_roots() {
            if root.id.contains('\n') || root.id.contains('\0') {
                return Err(format!("invalid media root id {:?}", root.id));
            }
            if !media_ids.insert(root.id.clone()) {
                return Err(format!("duplicate media root id {:?}", root.id));
            }
            match root.kind {
                RootKind::Path => {
                    if root.path.as_ref().map(|p| p.as_os_str().is_empty()).unwrap_or(true) {
                        return Err(format!("path media root {:?} needs a path", root.id));
                    }
                }
                RootKind::Saf => {
                    if root.tree_uri.as_deref().map(|u| u.trim().is_empty()).unwrap_or(true) {
                        return Err(format!("saf media root {:?} needs a tree_uri", root.id));
                    }
                }
            }
        }
        if self.media.thumbnail_cache_max_items == 0
            || self.media.thumbnail_cache_max_items > 10_000
        {
            return Err("thumbnail_cache_max_items must be 1..=10000".into());
        }
        if self.media.thumbnail_cache_max_bytes == 0
            || self.media.thumbnail_cache_max_bytes > 256 * 1024 * 1024
        {
            return Err("thumbnail_cache_max_bytes must be 1..=268435456".into());
        }
        // Phase 4: cloud sync pairs (seed config; root refs must name
        // existing shared roots, direction write targets must be writable).
        if self.cloud.sync_pairs.len() > crate::cloud::manager::MAX_PAIRS {
            return Err("too many sync pairs".into());
        }
        if !matches!(self.cloud.network_state.as_str(), "wifi" | "unmetered" | "metered" | "offline" | "unknown") {
            return Err(format!("invalid cloud network_state {:?}", self.cloud.network_state));
        }
        let mut pair_ids = std::collections::HashSet::new();
        for pair in &self.cloud.sync_pairs {
            pair.validate_shape()?;
            if !pair_ids.insert(pair.id.clone()) {
                return Err(format!("duplicate sync pair id {:?}", pair.id));
            }
            let source = self.find_root(&pair.source_root_id).ok_or_else(|| {
                format!("sync pair {:?} references unknown source root {:?}", pair.id, pair.source_root_id)
            })?;
            let dest = self.find_root(&pair.dest_root_id).ok_or_else(|| {
                format!("sync pair {:?} references unknown dest root {:?}", pair.id, pair.dest_root_id)
            })?;
            if pair.direction.allows_a_to_b() && dest.effective_read_only(self.read_only) {
                return Err(format!("sync pair {:?} writes to read-only dest root", pair.id));
            }
            if pair.direction.allows_b_to_a() && source.effective_read_only(self.read_only) {
                return Err(format!("sync pair {:?} writes to read-only source root", pair.id));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Config {
        serde_json::from_str(r#"{"root_dir":"/tmp/shared"}"#).unwrap()
    }

    #[test]
    fn legacy_root_dir_becomes_shared_root() {
        let c = base();
        assert_eq!(c.max_concurrent_transfers, 4);
        assert_eq!(c.transfer_timeout_secs, 120);
        let roots = c.effective_roots();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].id, "shared");
        assert_eq!(roots[0].kind, RootKind::Path);
        assert_eq!(roots[0].path.as_deref(), Some(std::path::Path::new("/tmp/shared")));
        assert!(c.validate().is_ok());
    }

    #[test]
    fn shared_roots_parse_and_validate() {
        let c: Config = serde_json::from_str(
            r#"{"root_dir":"/tmp/x","shared_roots":[
                {"id":"docs","name":"Docs","kind":"path","path":"/tmp/docs","tree_uri":null,"read_only":true},
                {"id":"sd","name":"SD Card","kind":"saf","path":null,"tree_uri":"content://tree/primary%3ADownload","read_only":false}
            ],"max_concurrent_transfers":2,"transfer_timeout_secs":30}"#,
        )
        .unwrap();
        assert!(c.validate().is_ok());
        let roots = c.effective_roots();
        assert_eq!(roots[1].kind, RootKind::Saf);
        assert!(roots[0].effective_read_only(false));
        assert!(!roots[1].effective_read_only(false));
        assert!(roots[1].effective_read_only(true), "global read_only wins");
    }

    #[test]
    fn invalid_configs_rejected() {
        let dup: Config = serde_json::from_str(
            r#"{"shared_roots":[{"id":"a","kind":"path","path":"/tmp/a"},{"id":"a","kind":"path","path":"/tmp/b"}]}"#,
        )
        .unwrap();
        assert!(dup.validate().is_err(), "duplicate root id");
        let saf_no_uri: Config =
            serde_json::from_str(r#"{"shared_roots":[{"id":"s","kind":"saf"}]}"#).unwrap();
        assert!(saf_no_uri.validate().is_err(), "saf without tree_uri");
        let mut c = base();
        c.max_concurrent_transfers = 0;
        assert!(c.validate().is_err());
        c.max_concurrent_transfers = 4;
        c.transfer_timeout_secs = 0;
        assert!(c.validate().is_err());
    }

    #[test]
    fn phase3_defaults_and_legacy_sync() {
        // Old config: everything defaults on, no sites/media.
        let c = base();
        for id in ["file_server", "websites", "media", "api", "dashboard"] {
            assert!(c.service_enabled(id), "{id} defaults enabled");
        }
        assert!(c.websites.is_empty() && c.media_roots.is_empty());
        assert!(!c.media.thumbnails_enabled);
        assert_eq!(c.media.thumbnail_cache_max_items, 128);
        assert_eq!(c.media.thumbnail_cache_max_bytes, 8 * 1024 * 1024);
        // Legacy fields decide when `services` is absent.
        let c: Config = serde_json::from_str(
            r#"{"root_dir":"/tmp/x","file_server_enabled":false,"api_enabled":false}"#,
        )
        .unwrap();
        assert!(!c.service_enabled("file_server"));
        assert!(!c.service_enabled("api"));
        assert!(c.service_enabled("websites"));
        // `services` wins over legacy when present (even partially).
        let c: Config = serde_json::from_str(
            r#"{"root_dir":"/tmp/x","file_server_enabled":false,
                "services":{"file_server":{"enabled":true},"dashboard":{"enabled":false}}}"#,
        )
        .unwrap();
        assert!(c.service_enabled("file_server"), "services object wins");
        assert!(!c.service_enabled("dashboard"));
        assert!(c.service_enabled("api"), "absent entry falls back");
        // media.enabled is the media fallback.
        let c: Config =
            serde_json::from_str(r#"{"root_dir":"/tmp/x","media":{"enabled":false}}"#).unwrap();
        assert!(!c.service_enabled("media"));
    }

    #[test]
    fn phase3_websites_and_media_roots_validate() {
        let c: Config = serde_json::from_str(
            r#"{"root_dir":"/tmp/x",
                "websites":[{"id":"site1","slug":"portfolio","name":"Portfolio","kind":"path","path":"/tmp/site","tree_uri":null,"enabled":true,"public":false}],
                "media_roots":[{"id":"music","name":"Music","kind":"path","path":"/tmp/music","tree_uri":null,"read_only":true}],
                "media":{"enabled":true,"thumbnails_enabled":false,"thumbnail_cache_max_items":128,"thumbnail_cache_max_bytes":8388608}}"#,
        )
        .unwrap();
        assert!(c.validate().is_ok());
        assert_eq!(c.effective_media_roots()[0].id, "music");
        for bad_slug in ["", "Portfolio", "-x", "x-", "a--b", "a/b", "a_b", "a b", ".."] {
            assert!(!valid_slug(bad_slug), "slug {bad_slug:?} must be invalid");
        }
        for good in ["a", "portfolio", "my-site-2", "0abc"] {
            assert!(valid_slug(good), "slug {good:?} must be valid");
        }
        let dup: Config = serde_json::from_str(
            r#"{"root_dir":"/tmp/x","websites":[
                {"id":"a","slug":"same","kind":"path","path":"/tmp/a"},
                {"id":"b","slug":"same","kind":"path","path":"/tmp/b"}]}"#,
        )
        .unwrap();
        assert!(dup.validate().is_err(), "duplicate slug");
        let bad: Config = serde_json::from_str(
            r#"{"root_dir":"/tmp/x","websites":[{"id":"a","slug":"Bad Slug","kind":"path","path":"/tmp/a"}]}"#,
        )
        .unwrap();
        assert!(bad.validate().is_err(), "invalid slug in config");
        let saf_no_uri: Config = serde_json::from_str(
            r#"{"root_dir":"/tmp/x","websites":[{"id":"a","slug":"ok","kind":"saf"}]}"#,
        )
        .unwrap();
        assert!(saf_no_uri.validate().is_err(), "saf site without tree_uri");
    }
}
