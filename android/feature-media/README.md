# android/feature-media

Phase 3 media library UI (Media screen: SAF media folders,
thumbnail toggle + bounded cache limits, browse info). Adaptation
note: single app module, manual pipeline, no Gradle/AndroidX (see
`docs/ARCHITECTURE.md`) — this directory marks the boundary instead
of duplicating an empty module. Code: `MainActivity.mediaScreen`,
`Prefs` media roots/thumbnail settings; streaming/thumbnails in the
Rust engine (`/api/v1/media…`), direct play only, no transcoding.
