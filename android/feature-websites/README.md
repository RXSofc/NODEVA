# android/feature-websites

Phase 3 website hosting UI (Websites screen: SAF site-folder picker,
slug/name/public/enabled editing, remove with confirmation, preview
URL, sandbox `shared/www` site). Adaptation note: single app module,
manual pipeline, no Gradle/AndroidX (see `docs/ARCHITECTURE.md`) —
this directory marks the boundary instead of duplicating an empty
module. Code: `MainActivity.websitesScreen` + website helpers,
`Prefs` website definitions/slug validation, serving in the Rust
engine at `/sites/{slug}/`. Public-vs-admin rules: `docs/API.md`.
