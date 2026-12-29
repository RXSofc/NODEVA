//! Phase 3 media library: bounded browse/search over `media_roots`,
//! Range streaming for audio/video, and a strictly bounded thumbnail
//! cache (generation itself is honestly unavailable — see thumbnails).

pub mod library;
pub mod metadata;
pub mod routes;
pub mod streaming;
pub mod thumbnails;
