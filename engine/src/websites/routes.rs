//! Sites admin CRUD: `GET|POST /api/v1/sites`,
//! `PATCH|DELETE /api/v1/sites/{id}` (auth + CSRF via middleware).
//!
//! Mutations are runtime-only: the engine does not persist them, so
//! Android persistence (the config passed at next start) is the restart
//! source of truth. Every mutation validates the whole resulting list
//! before committing — an invalid create/patch leaves the previous
//! list untouched (rollback).

use crate::api::{err, read_json};
use crate::config::{valid_slug, RootKind, WebsiteConfig};
use crate::saf;
use crate::state::SharedState;
use axum::{
    extract::{Path, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;

fn site_json(site: &WebsiteConfig) -> Value {
    let available = if site.is_saf() {
        saf::available()
    } else {
        site.path.as_ref().map(|p| p.is_dir()).unwrap_or(false)
    };
    json!({
        "id": site.id,
        "slug": site.slug,
        "name": site.name,
        "kind": site.kind.as_str(),
        "path": site.path.as_ref().map(|p| p.to_string_lossy().to_string()),
        "tree_uri": site.tree_uri,
        "enabled": site.enabled,
        "public": site.public,
        "url_path": format!("/sites/{}/", site.slug),
        "available": available,
    })
}

pub async fn sites_list(State(state): State<SharedState>) -> Response {
    let sites: Vec<Value> = state.websites_snapshot().iter().map(site_json).collect();
    Json(json!({
        "sites": sites,
        "persistence": "runtime_only",
        "note": "engine does not persist site changes; Android persistence is the restart source",
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub struct SiteBody {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<RootKind>,
    #[serde(default)]
    path: Option<Option<PathBuf>>,
    #[serde(default)]
    tree_uri: Option<Option<String>>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    public: Option<bool>,
}

/// Validate a candidate list as a whole; on error nothing is committed.
fn validate_list(sites: &[WebsiteConfig]) -> Result<(), Response> {
    if sites.len() > 64 {
        return Err(err(StatusCode::BAD_REQUEST, "invalid_site", "at most 64 websites"));
    }
    let mut ids = std::collections::HashSet::new();
    let mut slugs = std::collections::HashSet::new();
    for site in sites {
        if !valid_slug(&site.slug) {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "invalid_slug",
                "slug must match [a-z0-9][a-z0-9-]*, max 63 chars, no trailing or double '-'",
            ));
        }
        site.validate()
            .map_err(|e| err(StatusCode::BAD_REQUEST, "invalid_site", &e))?;
        if !ids.insert(site.id.clone()) {
            return Err(err(StatusCode::CONFLICT, "conflict", "duplicate site id"));
        }
        if !slugs.insert(site.slug.clone()) {
            return Err(err(StatusCode::CONFLICT, "conflict", "duplicate site slug"));
        }
    }
    Ok(())
}

fn apply_body(site: &mut WebsiteConfig, body: SiteBody) {
    if let Some(slug) = body.slug {
        site.slug = slug;
    }
    if let Some(name) = body.name {
        if !name.trim().is_empty() {
            site.name = name;
        }
    }
    if let Some(kind) = body.kind {
        site.kind = kind;
    }
    if let Some(path) = body.path {
        site.path = path;
    }
    if let Some(tree_uri) = body.tree_uri {
        site.tree_uri = tree_uri;
    }
    if let Some(enabled) = body.enabled {
        site.enabled = enabled;
    }
    if let Some(public) = body.public {
        site.public = public;
    }
    if site.name.trim().is_empty() {
        site.name = site.slug.clone();
    }
}

pub async fn site_create(State(state): State<SharedState>, req: Request) -> Response {
    let body: SiteBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let slug = body.slug.clone().unwrap_or_default();
    if !valid_slug(&slug) {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_slug",
            "slug must match [a-z0-9][a-z0-9-]*, max 63 chars, no trailing or double '-'",
        );
    }
    let mut sites = state.websites_snapshot();
    let id = match body.id.clone().filter(|i| !i.trim().is_empty()) {
        Some(id) => id,
        None => {
            // Generate a free id derived from the slug.
            let mut candidate = format!("site-{slug}");
            let mut n = 2;
            while sites.iter().any(|s| s.id == candidate) {
                candidate = format!("site-{slug}-{n}");
                n += 1;
            }
            candidate
        }
    };
    let mut site = WebsiteConfig {
        id,
        slug,
        name: String::new(),
        kind: RootKind::Path,
        path: None,
        tree_uri: None,
        enabled: true,
        public: false,
    };
    apply_body(&mut site, body);
    sites.push(site.clone());
    if let Err(r) = validate_list(&sites) {
        return r; // rollback: state untouched
    }
    match state.websites.lock() {
        Ok(mut guard) => *guard = sites,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "site lock"),
    }
    state.log("info", "websites", format!("site created: {} ({})", site.slug, site.id));
    (StatusCode::CREATED, Json(json!({ "site": site_json(&site) }))).into_response()
}

pub async fn site_patch(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let body: SiteBody = match read_json(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let mut sites = state.websites_snapshot();
    let idx = match sites.iter().position(|s| s.id == id) {
        Some(i) => i,
        None => return err(StatusCode::NOT_FOUND, "not_found", "unknown website"),
    };
    apply_body(&mut sites[idx], body);
    if let Err(r) = validate_list(&sites) {
        return r; // rollback: state untouched
    }
    let site = sites[idx].clone();
    match state.websites.lock() {
        Ok(mut guard) => *guard = sites,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "site lock"),
    }
    state.log("info", "websites", format!("site updated: {} ({})", site.slug, site.id));
    Json(json!({ "site": site_json(&site) })).into_response()
}

pub async fn site_delete(State(state): State<SharedState>, Path(id): Path<String>) -> Response {
    let mut sites = state.websites_snapshot();
    let before = sites.len();
    sites.retain(|s| s.id != id);
    if sites.len() == before {
        return err(StatusCode::NOT_FOUND, "not_found", "unknown website");
    }
    match state.websites.lock() {
        Ok(mut guard) => *guard = sites,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "site lock"),
    }
    state.log("info", "websites", format!("site deleted: {id}"));
    Json(json!({ "ok": true, "id": id })).into_response()
}
