//! Phase 3 website hosting: static sites at `/sites/{slug}/...` from a
//! filesystem folder or an Android SAF tree. Admin CRUD is runtime-only
//! (Android persistence is the restart source); serving is static-only
//! with conditional caching and Range. No gzip (see cache.rs).

pub mod cache;
pub mod handler;
pub mod mime;
pub mod routes;
