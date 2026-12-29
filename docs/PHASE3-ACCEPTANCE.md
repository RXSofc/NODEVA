# NODEVA Phase 3 — Acceptance Checklist

Honest status as of the Phase 3 build (versionCode 3 / 0.3.0). Legend:

- **Done** — implemented and verified in this workspace (build/tests/
  syntax checks named in the note).
- **Done (code)** — implemented, but only verifiable end-to-end once
  the parallel engine/Android/web work is integrated; needs a real run.
- **Pending device test** — can only be verified on Ariiq's phone.
- **Not done** — explicitly out of scope or deferred; not hidden.

Nothing in the "Pending device test" rows should be quoted as working
until it has actually been run on the phone. The Rust engine workstream
ran in parallel with the Android/web/docs workstream; rows that depend
on engine behaviour are **Done (code)** at best from this checklist's
side until the parent integration run proves them.

## Contract (shared Android ↔ engine ↔ web)

| Criterion | Status | Note |
|---|---|---|
| Start config adds `services:{file_server,websites,media,api,dashboard:{enabled}}`, all default enabled | Done (code) | `Prefs.engineConfigJson`; legacy `file_server_enabled`/`api_enabled` kept |
| Start config adds `websites:[{id,slug,name,kind,path,tree_uri,enabled,public}]` | Done (code) | Persisted in Prefs as JSON; slug validated in Kotlin/JS/Rust |
| Start config adds `media_roots:[{id,name,kind,path,tree_uri,read_only}]` (sandbox always first) | Done (code) | Media always read-only |
| Start config adds `media:{enabled,thumbnails_enabled,thumbnail_cache_max_items,thumbnail_cache_max_bytes}`, thumbnails off, cache 128 / 8 MiB | Done (code) | Adjustable in Media screen + Settings |
| JNI `nativeServices()` / `nativeServiceAction(id,action)` declared; status JSON carries `services` array | Done (code) | `EngineBridge.kt`; Android parses defensively and falls back to persisted flags |
| Auth + CSRF pattern from Phase 2 applies to all new mutations | Done (code) | Web sends `X-CSRF-Token` on every POST/PATCH/DELETE via shared `api()` |

## Android

| Criterion | Status | Note |
|---|---|---|
| Prefs persist service flags, website definitions, media roots, thumbnail settings + cache limits (existing JSON mechanism; Keystore still only for the password hash) | Done (code) | Phase 2 `svc_files`/`svc_api` migrate forward |
| Services screen: real list, name/status/health/description/connections/config/error per service | Done (code) | Live from `nativeServices()` when running, persisted flags when stopped |
| Start/stop via JNI when server runs; enabled-flag persist when stopped | Done (code) | Flag persisted first either way |
| Websites screen: add via SAF picker (persistable, read-only grant), slug/name/public/enabled edit, remove with confirmation, preview URL `http://IP:port/sites/{slug}/`, slug validation + uniqueness + reserved names | Done (code) | Public flip warns first; SAF grant released only when unreferenced |
| Sandbox site creation (`shared/www` + starter `index.html`) | Done (code) | Login-required until marked public |
| Media screen: add/remove SAF media dirs, thumbnail toggle + cache limits, browse info (sandbox count capped, dashboard link) | Done (code) | SAF trees not scanned just for a count |
| Files screen unchanged from Phase 2 | Done | Same code paths; root picker generalized |
| API screen: endpoint list + status/base URL/sessions | Done (code) | |
| Dashboard screen: URL/status/access + open in browser | Done (code) | Disabled honestly when server stopped |
| Settings: service toggles, media-cache limits, connection section | Done (code) | |
| Foreground notification lists active services (status/services JSON), Stop action kept, refresh on service action/network change | Done (code) | `ACTION_REFRESH` no-ops when engine is down |
| Network change: IP/URL refresh on resume + connectivity callback, no new permission | Done (code) | `ACCESS_NETWORK_STATE` already granted |
| Vector line icons: globe/media/api/dashboard/server, consistent 1.7dp stroke, no emoji | Done | aapt2 compile/link passes; grep-verified |
| Identity preserved: graphite/off-white/steel/deep green/amber, sharp corners, no gradient/glass/AISLOP | Done | Same Palette/tokens as Phase 1/2 |
| Manifest versionCode 3 / versionName 0.3.0, no new permissions | Done | aapt badging verified on a scratch link (not the shipped APK) |
| Kotlin compiles against android-34 + generated R | Done | `kotlinc` to a scratch jar, exit 0 (no cargo, no final APK from this workstream) |

## Web dashboard

| Criterion | Status | Note |
|---|---|---|
| Tabs: Overview / Files / Services / Websites / Media, keyboard accessible (arrow keys, roving tabindex, aria-selected) | Done (code) | |
| Phase 2 file manager preserved (browse/search/sort/pagination/upload DnD/move/copy/transfers/read-only) | Done (code) | Moved into Files tab; transfers/activity into Overview |
| Services tab: list + start/stop with status/health/connections/config/error | Done (code) | `GET/POST /api/v1/services…` |
| Websites tab: CRUD form (slug/name/path/public/enabled), slug validation, enable/public toggles, edit, delete with confirmation | Done (code) | Sends `{slug,name,kind:"path",path,enabled,public}` only when a path is typed |
| Web honestly states SAF sites are added from the Android app; SAF sites shown with kind badge, folder not editable from web | Done | Form copy + per-site note |
| Media tab: browse/search/type filter/sort, count | Done (code) | `GET /api/v1/media?q=&type=&sort=` |
| Audio/video player with native controls + Range stream URL; image view; download link | Done (code) | No player library |
| Unsupported-codec message (`canPlayType` + error event), download offered | Done (code) | No transcoding, stated in UI |
| Thumbnail with vector placeholder on 404/501 (thumbnails disabled) | Done (code) | `onerror` swaps in inline SVG line icon |
| Overview: services summary + connection + config summary + transfers + activity | Done (code) | |
| Low-frequency refresh: 12 s only on Overview/Services tab and page visible; pauses when hidden; other tabs on-demand | Done (code) | Transfer poll still 1.5 s only while a transfer is active |
| Responsive, no CDN/framework/chart, no emoji/gradient/glass | Done | Grep-verified; same CSS tokens |
| Server text via `textContent` only | Done | Only `innerHTML` is static SVG icon literals |
| JS syntax valid | Done | `node --check web/scripts/nodeva.js` passes |

## API / engine behaviour (parallel workstream — integration proves it)

| Criterion | Status | Note |
|---|---|---|
| `GET /api/v1/services`, `POST /api/v1/services/{id}/start\|stop` | Done (VM integration) | Contract in `docs/API.md` |
| `GET/POST /api/v1/sites`, `PATCH/DELETE /api/v1/sites/{id}`, serving at `/sites/{slug}/` | Done (VM integration) | Incl. traversal rejection, disabled → 503 site_disabled |
| Public site reachable without login; private site + API still require auth | Done (VM) + pending device test | Security-critical; test explicitly |
| `GET /api/v1/media` search/type/sort, `…/{id}/stream` Range, `…/{id}/thumbnail` 404/501 when disabled | Done (VM integration) | |
| Thumbnail cache respects item/byte caps | Done (VM) + pending device test | Watch cache growth in profiling |
| Stopped service routes refuse cleanly; other services unaffected | Done (VM integration) | |
| SAF-backed site/media serving through the fd bridge | Pending device test | Provider behaviour varies |

## Performance (targets, not guarantees)

| Criterion | Status | Note |
|---|---|---|
| Idle RAM < 40 MB, small workload < 70 MB on a 2 GB phone | Pending device test | Procedure: `docs/ARCHITECTURE.md` → Profiling (Phase 3 scenarios added) |
| All-services idle vs minimal-services idle cost measured | Pending device test | The service manager's real overhead |
| Media browse ≥1,000 items + video seeking without PSS growth ∝ file size | Pending device test | Fixed 64 KiB buffers |
| Thumbnail ON cold-cache cost + cache cap behaviour | Pending device test | Default remains OFF |
| Release APK < 15 MB | Pending build measurement | Parent builds final APK after integration |
| Foreground service + notification survive screen-off / OEM battery saver; Wi-Fi IP change updates URL/notification | Pending device test | Record manufacturer + Android version |

## Documentation

| Criterion | Status | Note |
|---|---|---|
| `docs/API.md`: Phase 3 services/websites/media endpoints, public-vs-admin, curl examples | Done | |
| `docs/ARCHITECTURE.md`: service manager, websites, media, resource behaviour, profiling procedure, remote-access-off stance, limitations | Done | |
| `docs/PHASE3-ACCEPTANCE.md` (this file) with honest statuses | Done | |
| `README.md`: Phase 3 summary + build/install | Done | |
| `android/feature-services|websites|media/README.md` explaining the single-module adaptation | Done | Code stays in the app module (manual pipeline); no empty duplicate modules |

## Explicitly not in Phase 3

- Personal cloud / sync (Phase 4); resumable uploads; transcoding.
- TLS, mDNS, remote access/port forwarding (discouraged, not built).
- Per-site auth beyond public vs admin-login; server-side site code.
- Play Store release signing (debug-signed sideload APK).

## Verification from the Android/web/docs workstream

- `aapt2 compile` + `link` against android-34: exit 0; badging shows
  `versionCode 3 / versionName 0.3.0`, same 6 permissions, no storage
  permission. (Scratch output in `/tmp`; Phase 1/2 APKs untouched,
  final APK is the parent's build after engine integration.)
- `kotlinc` compile of all `com.nodeva.app/*.kt` against
  `android.jar` + generated `R.jar`: exit 0.
- `node --check web/scripts/nodeva.js`: passes. HTML checked for
  duplicate ids, JS-referenced ids all present, balanced tags.
- Grep: no emoji, no CSS gradients, no external URLs/CDN in `web/`.
- Not verifiable here: anything needing the integrated Phase 3 engine
  (live service actions, site serving, media streaming/thumbnails),
  SAF picker behaviour, notification rendering, and all on-device
  performance — see Pending rows above.
