# NODEVA — Technical Architecture (Phase 4)

**Name:** NODEVA — *Your old phone. Your own infrastructure.*
A lightweight, self-hosted home server that runs inside an Android app:
no Linux distro, no JVM server, no containers, no mandatory cloud.

Phase 1 delivered the server lifecycle, auth, and a sandboxed file
server. Phase 2 turned that into a real file manager: multiple storage
roots including SAF-picked folders, opaque file ids, a versioned
`/api/v1/*` API with CSRF protection, move/copy, search/sort/
pagination, and a transfer manager with progress + cancellation.
Phase 3 adds the service manager (file server / websites / media /
API / dashboard, individually startable/stoppable), static website
hosting at `/sites/{slug}/`, and a direct-play media library — all on
the same engine, port, auth, and SAF bridge. Phase 4 adds the
optional Personal Cloud service (`cloud`, the sixth service): sync
pairs between shared roots with a manifest baseline, dry-run plans
and conflict policies. The API contract lives in `docs/API.md`,
the sync client contract in `docs/SYNC-PROTOCOL.md`; acceptance
status in `docs/PHASE4-ACCEPTANCE.md` (earlier checklists remain
for their builds).

## Stack decision (and why)

| Layer | Choice | Justification |
|---|---|---|
| Server engine | Rust + Axum + Tokio | Concurrent networking, streaming, auth and file ops are the performance-critical core. Memory-safe without GC; small native `.so`. |
| Password hashing | Argon2id (`argon2` crate) | OWASP-recommended; runs once per login, fine on old phones. |
| Android shell | Kotlin, native Views, no AndroidX | Lifecycle/UI/notifications/permissions are Kotlin's job per the skill. Compose would need Gradle + AndroidX + compiler plugin (megabytes, build weight) for zero functional gain on 2 GB phones. The design tokens are shared with the web UI, so a later Compose port keeps the identical identity. |
| Build | Manual pipeline, no Gradle | `cargo → kotlinc → aapt2 → d8 → zipalign → apksigner`. Proven lightweight on this VM (VEXLANE Mini, 13 KB). Gradle returns when dependencies justify it. |
| Web admin | Vanilla HTML/CSS/JS, embedded in the engine binary | No framework, no CDN, works offline on LAN. Served by Rust via `include_str!` from `web/index.html`, `web/styles/nodeva.css`, `web/scripts/nodeva.js` — those three paths are load-bearing, do not rename. |
| Storage | Multi-root: app sandbox + SAF trees | Phase 1 was sandbox-only. Phase 2 adds user-picked SAF folders via the fd bridge below. Each root reports `read_only` / `available`; entries carry per-entry `capabilities`. |
| Services | In-engine service manager, one port | Phase 3/4: six services share the Axum router; enabling/disabling is a state flag checked per route group, not five processes/ports. A stopped service costs a boolean check, nothing else. |
| Media | Direct play, Range streaming, opt-in thumbnails | No transcoding ever (a 2 GB phone cannot). Thumbnails off by default, hard-bounded cache (128 items / 8 MiB default) when on. |

Dependencies deliberately *not* taken: tower-http (own middleware is ~40
lines: auth + CSRF + concurrency semaphore), tracing (own bounded log
ring, 512 entries, visible in-app), SQLite (config is a handful of
keys), multipart parsing (raw-body streaming upload).

## Android ↔ Rust communication

One tiny JNI boundary (`EngineBridge` ↔ `jni_bridge.rs`). Phase 1
calls, unchanged:

- `nativeStart(configJson) -> statusJson` — config in, bind result out
- `nativeStop() -> statusJson` — graceful shutdown via oneshot channel
- `nativeStatus() -> statusJson` — polled by UI at 0.5 Hz while visible
- `nativeLogs() -> logsJson`, `nativeHashPassword(pw) -> PHC string`

Phase 2 adds the SAF bridge calls (next section). Phase 3 adds two
calls: `nativeServices() -> {services:[…]}` and
`nativeServiceAction(id, "start"|"stop") -> {services:[…]}`; the
`nativeStatus()` JSON also gains a `services` array, which the
foreground-service notification uses to list active services. The
start config gains `services`, `websites`, `media_roots`, and
`media` (thumbnail settings) — see `Prefs.engineConfigJson` and
`docs/API.md`. HTTP traffic itself
never crosses JNI per request; only SAF file operations do, because
only Kotlin can talk to `DocumentsProvider`s. The engine runs on its
own thread with a 2-worker Tokio runtime inside the app
process/sandbox. The Android foreground service owns lifecycle + the
persistent notification with a Stop action; it does not proxy traffic.

ABIs: `arm64-v8a`, `armeabi-v7a`, `x86_64`, compiled against API 26
(Android 8.0+), matching `minSdk 26`, `targetSdk 34`.

## Storage roots and the SAF fd bridge

A SAF tree URI (`content://…/tree/…`) has no real filesystem path, so
Rust cannot `open()` it. Phase 2 bridges it through file descriptors:

1. The user picks a folder with `ACTION_OPEN_DOCUMENT_TREE`; Kotlin
   takes a persistable URI permission and registers the root
   (`id`, display name, tree URI, read-only flag) in the engine config.
2. For metadata operations (list children, stat, mkdir, rename,
   delete, move within the tree) Kotlin uses `DocumentFile` /
   `DocumentsContract` and returns plain data (name, size, mtime,
   mime, document id) to Rust over JNI. Rust maps document ids to the
   opaque API ids; clients never see URIs or paths.
3. For byte streaming (download, upload, copy), Kotlin opens a
   `ParcelFileDescriptor` via `ContentResolver.openFileDescriptor`
   and passes the raw fd number to Rust, which wraps it in a
   `std::fs::File` (`FromRawFd`) and streams with the same 64 KiB
   buffers as sandbox files. Ownership transfers exactly once: Rust
   closes the fd when the stream ends; Kotlin must not close it after
   handing it over.
4. Writes go through `openFileDescriptor(uri, "wt")` on a document
   created via `DocumentsContract.createDocument`. The `.part` +
   rename pattern used in the sandbox maps to creating a temp document
   and renaming it on success where the provider supports rename;
   providers that don't support it fall back to writing the final name
   directly (documented limitation below).

Failure modes are first-class: a revoked SAF permission, an unmounted
SD card, or a provider that died makes the root `available: false`
and its endpoints return `503 root_unavailable` — the rest of the
server keeps running. Cross-root move is copy + delete through the
transfer manager, never a blind rename.

The sandbox root remains the default and needs no permission at all.

## Opaque ids

Phase 1 addressed files by sandbox-relative path. Phase 2 ids are
opaque tokens encoding (root, location) server-side; clients store
only `{id, name}` breadcrumb stacks. This keeps SAF document ids and
real paths out of URLs, logs, and browser history, and lets the
storage layout change without breaking clients. Ids are validated on
every request: sandbox paths are still normalized + canonicalized
(`..`, absolute paths, symlink escapes rejected, unit-tested), SAF
document ids are checked to belong to their root's tree.

## Transfer manager

Uploads, downloads, and copies are registered as transfers
(`id`, `kind`, `name`, `bytes_done`, `total_bytes`, `status`,
`started_unix`) in a bounded in-memory registry:

- Streaming loops update `bytes_done` as chunks move (64 KiB buffers,
  files never fully in RAM); the web UI polls `GET /api/v1/transfers`
  every 1.5 s **only while a transfer is active**, then stops —
  an idle phone does zero polling work.
- `POST /api/v1/transfers/{id}/cancel` flips a cancellation flag the
  streaming loop checks per chunk; partial `.part` files are removed,
  the final name is never left corrupt. Cancellation is best-effort:
  a transfer that finishes first reports `completed`.
- Finished transfers stay listed briefly for the UI, then are pruned;
  the registry is capped so it cannot grow without bound.
- The concurrency semaphore (32) still bounds total connections;
  excess requests get `503 busy`.

Resumable *downloads* work via HTTP Range. Resumable *uploads*
(chunked append with offset negotiation) are still future work — an
interrupted upload restarts, but never corrupts the destination.

## Web file manager (Phase 2, now the Files tab)

Vanilla JS against `/api/v1/*` only: login, status strip
(running/port/read-only/sessions), root selector + breadcrumb,
browse with sort (header click or select), name search, "Load more"
pagination (100/page), upload via file picker and desktop
drag-and-drop (XHR, per-file progress, sequential queue), download
links, mkdir, rename, delete with confirmation, move/copy destination
picker (roots + folders in the current directory), transfer list with
progress + cancel, activity log, logout. Read-only state (server flag
+ per-entry `capabilities`) hides/disables mutations. All
server-provided text is rendered with `textContent` (no `innerHTML`
from server data), controls are real buttons with visible focus and
aria labels, layout is responsive, icons are inline SVG line icons,
identity is graphite / off-white / deep green / amber, dark by default
with light via `prefers-color-scheme` or a manual toggle. The CSRF
token lives in JS memory and is refreshed from `GET /api/v1/session`
on page load.

## Service manager (Phase 3)

Six services — `file_server`, `websites`, `media`, `api`, `cloud`
(Phase 4), `dashboard` — run inside the one Rust engine on the one configured
port. There are no extra processes, ports, or wake locks per service.

- **State** lives in the engine: each service has `enabled` (persisted
  by Android, handed in at start), live `status`
  (`running`/`stopped`/`disabled`/`error`), `health`,
  `active_connections`, last `error`, and a small `config` summary.
  `GET /api/v1/services` and JNI `nativeServices()` expose the same
  shape; `POST /api/v1/services/{id}/start|stop` and JNI
  `nativeServiceAction` drive it.
- **Gating** is per route group: a stopped service's routes return
  `503`/disabled instead of serving, and its background work (media
  scan, thumbnail generation) does not run. Idle cost of a disabled
  service is zero beyond the flag.
- **Persistence** is Android's job: `Prefs` stores each enabled flag
  (default all enabled; Phase 2 `svc_files`/`svc_api` keys migrate
  forward). Toggling in the app or dashboard persists first, then
  applies live when the server is running — so live state and next
  start never disagree silently.
- **Notification** reflects reality: the foreground-service
  notification lists the active services from the status/services
  JSON and is refreshed on service actions and network changes
  (`ServerService.ACTION_REFRESH`), keeping the Stop action.
- Stopping `api` or `dashboard` removes those HTTP surfaces; the
  Android app (JNI, no HTTP) can always turn them back on. That is
  the escape hatch, by design.

## Website hosting (Phase 3)

A site is a definition `{id,slug,name,kind,path,tree_uri,enabled,
public}` persisted by Android and served at `/sites/{slug}/`:

- `kind: "path"` folders (e.g. `shared/www` in the sandbox) are served
  with the same normalize + canonicalize sandbox checks as files;
  `kind: "saf"` folders go through the SAF fd bridge. Static files
  only: `index.html` at the root, content type by extension, no
  directory listing, no server-side execution, no writes.
- **Public vs admin** is per site and explicit: default sites require
  the admin login like everything else. A `public: true` site is the
  *only* unauthenticated content NODEVA serves, and it exposes just
  that folder's static files — never the API, file manager, media, or
  dashboard. The app and dashboard warn before flipping a site public.
- Slugs are validated identically in Kotlin, JS, and Rust
  (`^[a-z0-9][a-z0-9-]{0,62}$`, no trailing hyphen, reserved names
  `api/sites/assets/admin/health` rejected, unique across sites).
- The web dashboard cannot open Android's SAF picker, so it only
  creates `kind: "path"` sites from a typed existing path and says so
  in the form; SAF sites are added in the Android app. Both sides can
  edit name/slug/enabled/public and delete definitions (deleting a
  definition never deletes the folder; the SAF grant is released only
  when no other root/site/media folder references the same tree).

## Media library (Phase 3)

- **Roots:** the sandbox shared folder is always a media root (media
  copied/uploaded there is browsable with zero setup); SAF folders
  added in the app follow. Media access is always read-only.
- **Browse/search:** `GET /api/v1/media?q=&type=&sort=` returns opaque
  ids plus display metadata (`name,kind,size,modified_unix,mime,
  root_id,relative`). Listing is bounded/paginated server-side like
  files; the app deliberately does not recursively scan SAF trees just
  to show a count.
- **Streaming:** `GET /api/v1/media/{id}/stream` is Range streaming of
  the original bytes — **direct play only, no transcoding**. If the
  browser/TV lacks the codec, the dashboard says so plainly and offers
  download; it never pretends to convert.
- **Thumbnails:** off by default (decoding costs CPU/RAM on the target
  hardware). When enabled, generation is lazy with a hard-bounded
  cache (`thumbnail_cache_max_items` 128, `thumbnail_cache_max_bytes`
  8 MiB by default, both user-adjustable). Disabled/unavailable
  thumbnails return `404`/`501`; clients render a vector placeholder.
- The dashboard player uses native `<audio>`/`<video controls>` (no
  player library), `canPlayType` + error events for the codec message,
  and stops/releases the stream on close.

## Personal Cloud sync (Phase 4)

Optional service `cloud` (`engine/src/cloud/`): sync pairs between
two existing shared roots (path or SAF) on the same device.
A = `source_root_id`, B = `dest_root_id`; `to_nodeva` A→B,
`from_nodeva` B→A, `two_way` both. Stopping/disabling `cloud`
gates every cloud/sync route with 503, cancels active syncs and
releases replay nonces; pause-all (`POST /api/v1/cloud/pause`)
cancels and blocks starts without stopping the service.

- **State**: `<data_dir>/cloud/state.json` (pairs, pending
  conflicts, last-50 history, paused) + per-pair manifest
  `<data_dir>/cloud/manifests/<pair_id>.jsonl`. `data_dir` comes
  from config (Android passes its app-private files dir; the temp
  default is dev-only). Config `cloud.sync_pairs` only seeds the
  first run; afterwards the state file is the source of truth.
  Every write is tmp + fsync + rename with in-memory rollback on
  failure. Corrupt state/manifest is a hard error, never silently
  overwritten. JSONL instead of a database: no dependency,
  streamable, human-repairable, and it holds only relative
  path/size/mtime/SHA-256/state — no contents, no secrets.
- **Comparator (staged)**: bounded recursive metadata scan
  (depth ≤ 32, ≤ 50 000 files, `truncated` flag; symlinks/invalid
  names skipped and reported) → compare against the manifest
  baseline → SHA-256 **only** for changed/ambiguous candidates
  (same-size mtime drift, both-added, both-changed). SHA-256 is
  implemented in-tree (`cloud/hash.rs`, FIPS test vectors) because
  neither `sha2` nor `blake3` is in the dependency tree or the
  offline build cache; it streams in 64 KiB chunks. `newest` needs
  a > 2 s mtime gap, else the file becomes a pending conflict.
  Renames are detected by size + baseline hash and applied as
  moves; case-insensitive path collisions become conflicts.
- **Execution**: dry-run plan first (add/update/delete/conflict/
  skip/moves, changes nothing). Copies stream to
  `<name>.nodeva-part` on the destination, verify SHA-256, then
  atomic-rename over the original (SAF: fd streaming, rename-swap
  with `.nodeva-old` backup, copy fallback). The original is never
  deleted before the replacement verifies. Cancel is per-chunk;
  transient IO retries ≤ 3 with exponential backoff; destination
  free space is checked via `statvfs` on path roots (SAF exposes
  none — write failures are per-file errors with temp cleanup).
  The manifest is updated only for verified files (checkpoint
  every 100 ops), so a killed run leaves a consistent baseline and
  stale `.nodeva-part` temps are cleaned at the next run/start.
- **Conflicts** are never silently overwritten: `ask` (default)
  records a pending conflict and skips the file; `keep_both`
  writes `name (conflict YYYYMMDD-HHMMSS).ext`; `keep_local` /
  `keep_remote` / `newest` apply the named winner. Resolution is
  via `POST /api/v1/sync/conflicts/{id}/resolve`.
- **Deletions** default to `never`; `propagate` is opt-in and a
  run must also carry `confirm_deletions: true` (after a dry-run).
  Scheduled runs never confirm deletions.
- **Scheduler**: 60 s in-engine tick **while the server process
  lives**; due pairs start when cloud is running and not paused.
  Waking a dead process is Android WorkManager's job (UI layer,
  next phase). SAF change notifications are unreliable, so there
  is no folder watching — scheduled/manual scan, stated plainly.
  `network_requirement` is checked against config
  `cloud.network_state` supplied by Android (the engine cannot see
  the radio); manual starts are not blocked by it.
- **Replay protection**: start/resolve/delete-pair accept
  `X-Nodeva-Nonce` + `X-Nodeva-Timestamp` (±300 s window,
  single-use, bounded cache), enforced when sent and required
  when `cloud.require_nonce` is set. Auth + CSRF apply as usual.
- Empty directories are not synced (files only); parent dirs are
  created on copy and left behind on delete.


## Network changes

The phone's LAN IP can change when Wi-Fi reconnects. Android refreshes
displayed URLs on resume and via a `ConnectivityManager`
default-network callback (existing `ACCESS_NETWORK_STATE`, no new
permission), and refreshes the foreground notification to match. The
engine bind itself is unchanged (loopback vs `0.0.0.0`); other devices
must use the new URL — a router DHCP reservation keeps it stable.
There is no mDNS/Bonjour advertisement in Phase 3 (remote access of
any kind — port forwarding, tunnels, relay — remains out of scope and
explicitly discouraged; LAN + login is the model).

## Resource behaviour (Phase 3 additions)

- Dashboard polling is low-frequency and scoped: 12 s refresh only
  while the Overview/Services tab is active *and* the page visible;
  transfers poll at 1.5 s only while one is active (Phase 2 rule);
  websites/media load on tab open and on demand. An idle dashboard on
  the Files tab does no periodic requests.
- Android UI polls engine status at 0.5 Hz only while visible
  (unchanged); service actions are single JNI calls, not polling.
- Media/site serving reuses the 64 KiB streaming buffers and the
  32-connection semaphore; thumbnail cache and log/transfer registries
  are all hard-bounded. Nothing in Phase 3 adds a background scan
  loop: media listing happens on request.

## Security model

- **Loopback by default.** Binds `127.0.0.1` until the user explicitly
  enables LAN (`0.0.0.0`) in setup/settings, with a warning dialog.
  The engine refuses LAN mode without an admin password hash.
- **Auth on everything** except `GET /api/v1/health`, the login
  page assets, and sites the user explicitly marked `public: true`
  (static files from that one folder only — see Website hosting). Argon2id verify runs even for wrong usernames (timing),
  username compared in constant time.
- **Sessions:** 256-bit random tokens, HttpOnly + SameSite=Strict
  cookie (or Bearer for API clients), 12 h expiry, revocable on
  logout.
- **CSRF (new in Phase 2):** cookie-authenticated mutations must send
  `X-CSRF-Token`; the token is bound to the session and only ever
  handed to an authenticated page (`login` / `session` responses).
  Bearer-token requests skip CSRF (not ambient authority).
  SameSite=Strict is defense-in-depth, not the only barrier.
- **Login rate limit:** 5 failures / 5 min per IP → lockout window.
- **Path/id sandbox:** see "Opaque ids" above. SAF access is limited
  to trees the user explicitly granted; NODEVA never requests broad
  storage permissions.
- **Uploads** stream to `<name>.part`, rename on success, never
  silently overwrite (suffix `(1)`, `(2)`…), hard size cap
  (2 GiB default).
- **Concurrency cap** (32) via semaphore; excess gets HTTP 503.
- **Secrets:** no hardcoded credentials. The admin password is created
  or generated at setup, hashed with Argon2id, and the hash is
  encrypted at rest with an Android Keystore AES-GCM key. Logs never
  contain passwords or tokens.
- **Cleartext HTTP on LAN** in Phase 3 (no CA exists for a phone IP).
  Auth + CSRF still required; never port-forward to the internet.
  Self-signed TLS / Tailscale-style access is a Phase 6 topic.

## Performance engineering (targets, not fabricated claims)

Targets from the brief: idle RAM < 40 MB, small workload < 70 MB,
release APK < 15 MB, minimal idle CPU. What the implementation does
to get there: 2 Tokio workers, 64 KiB streaming buffers (files never
fully in RAM), bounded log ring and transfer registry, bounded
concurrency, no polling loops in the engine (event-driven), web UI
polls transfers only while one is active, Android UI polls status
only while visible, services that are off cost nothing,
`opt-level=z` + LTO + stripped `.so`.

These are **targets, not guarantees**. Actual RAM/CPU on a low-end
phone must be measured on device with the procedure below; until then
no number in this repo should be quoted as measured.

### Profiling procedure (low-end phone)

Prerequisites: the target phone (ideally a real 2 GB RAM device) with
USB debugging, `adb` on the PC, NODEVA installed and set up, a second
device/browser on the same Wi-Fi for generating load.

1. **Baseline idle.** Start the server, wait 60 s with no clients.
   ```bash
   adb shell dumpsys meminfo com.nodeva.app
   adb shell top -b -n 1 -p $(adb shell pidof com.nodeva.app)
   ```
   Record `TOTAL PSS` and `%CPU`. Repeat 3×, 30 s apart; idle CPU
   should be ~0 between samples.
2. **Small workload.** From the browser: log in, browse a folder with
   ≥500 entries, search, then upload a 100 MB file and download it
   back while sampling every 5 s:
   ```bash
   adb shell dumpsys meminfo com.nodeva.app | grep -E 'TOTAL|Native Heap|Dalvik Heap'
   adb shell top -b -n 1 -p $(adb shell pidof com.nodeva.app)
   ```
   Watch that PSS stays roughly flat during streaming (buffers are
   fixed-size; growth proportional to file size = a bug).
3. **Android Profiler** (Android Studio → Profiler → attach to
   `com.nodeva.app`): CPU timeline during the same upload/download,
   memory graph for native allocations, energy profiler for wake-lock
   behaviour with the screen off. Note: Profiler adds overhead —
   use it for shape, `dumpsys`/`top` for numbers.
4. **Soak.** Leave the server running overnight on Wi-Fi with the
   screen off; check in the morning that the foreground service is
   still alive, then re-run step 1. Note any OEM battery-saver kill
   (manufacturer + Android version) — that is data, not a failure to
   hide.
5. **Record** device model, Android version, RAM, APK size
   (`ls -l build/nodeva.apk`), and the numbers in the acceptance
   checklist (`docs/PHASE3-ACCEPTANCE.md`) with the date. Compare
   against the targets above; report misses as misses.

Test scenarios to cover while profiling: idle, browse/search large
folder, single large upload, single large download, two parallel
transfers, SAF root on SD card (if available), cancel mid-transfer,
server left running with screen off. Phase 3 adds: idle with all five
services enabled vs only file_server+dashboard (the difference is the
service manager's real cost), media browse over a folder with ≥1,000
media files, video Range streaming/seeking from a second device,
thumbnail generation ON with a cold cache (watch PSS + time-to-first-
thumbnail; then confirm the cache stops growing at its item/byte
caps), a public site fetched without login while the API still
returns 401, and a Wi-Fi reconnect (IP change) with the notification
and Overview URL updating.

## Screens (Android) / Web admin

Setup → Overview / Services / Files / Network / Activity / Settings,
all functional against the real engine (start/stop, real IP/port, real
logs, real file list). Phase 2 adds root management (add/remove SAF
folder, read-only toggle) to Files/Settings. Phase 3 makes Services a
real service manager (live status/health/connections/error/config,
start/stop via JNI when running, persisted flags when stopped) with
per-service screens: Websites (SAF add, slug/name/public/enabled edit,
remove with confirmation, preview URL), Media (SAF media folders,
thumbnail toggle + cache limits, browse info), Files (Phase 2), API
(endpoint list + status), Dashboard (URL/status/open). Settings gains
service toggles, media-cache limits, and a connection section.
Personal Cloud (Phase 4) has its Android screen (Services →
Personal Cloud: overview, pair CRUD with SAF root picking, dry-run
preview with explicit deletion confirmation, progress + cancel,
pause-all/resume, side-by-side conflict resolution, activity) and a
web dashboard Cloud tab with the same management surface; the browser
never syncs its own folders. Android talks to the engine over JNI
(`nativeCloud(action, payloadJson)` mirroring the HTTP payloads,
`nativeSetNetworkState` for live ConnectivityManager updates), the
same owner-local pattern as Phase 3 services. Android supplies
`data_dir` (app-private files dir) and `cloud.network_state` in the
start config and pushes network changes live. Scheduled sync is the
in-engine 60 s tick while the foreground service lives (minimum pair
interval 30 min, scheduled runs never confirm deletions); waking a
dead process needs AndroidX WorkManager, which is not in the manual
toolchain — `CloudSupport.kt` documents the stub interface honestly
instead of faking it. Web admin: the full file manager described
above. Same visual identity
both sides: graphite / warm off-white / steel / deep green / amber,
sharp corners, thin rules, no gradients, no glass, no emoji icons,
dark + light.

## Known limitations (Phase 3)

- Debug-signed APK (sideload only; Play Store needs release AAB + key).
- SAF providers vary: some don't support rename/move within the tree,
  report size/mtime as unknown, or are slow to list large folders.
  NODEVA degrades per-root (`available`, capabilities) instead of
  failing globally, but behaviour will differ between internal
  storage, SD cards, and cloud-backed providers. The same applies to
  SAF-backed websites and media roots.
- Media is direct-play only: no transcoding, no subtitle extraction,
  no library metadata/artwork scraping. Codec support is the client's.
- Thumbnails are opt-in and best-effort (format support varies);
  disabled thumbnails are a placeholder, not an error.
- Websites are static only: no server-side code, no directory
  listing, no per-site auth beyond public vs admin-login, no custom
  domains/TLS. Public means public to the whole reachable network.
- Personal cloud syncs roots on this device only (no remote peer
  transport yet; `docs/SYNC-PROTOCOL.md` fixes the client contract),
  scheduled sync only while the server/foreground service runs (no
  WorkManager wake-up in the manual toolchain — documented stub in
  `CloudSupport.kt`), SAF free space is not measurable (write failures
  surface per-file), no resumable uploads (Range
  downloads/streams work), no folder download/upload from the browser.
- Plain HTTP on LAN; no TLS, no mDNS, no remote access. Never
  port-forward to the internet.
- IP changes are handled in the UI/notification, but clients holding
  the old URL must reconnect to the new one.
- Android/manufacturer battery savers may kill the foreground service
  on some devices; wake lock is opt-in. 24/7 uptime is not promised.
- RAM/CPU figures are targets until measured on a real low-end phone
  with the profiling procedure above.
- Legacy `/api/*` endpoints remain for compatibility and are
  deprecated (see `docs/API.md`); they may be removed in a later phase.

## Next

WorkManager wake-up for scheduled sync (needs a Gradle/AndroidX
build), a remote sync peer transport per `docs/SYNC-PROTOCOL.md`,
resumable uploads, Android unit tests + JNI integration test on
device, then TLS/remote-access hardening per the original plan.

## Always-on background (0.6.0)

Foreground-service lifecycle, boot auto-start (opt-in), was-running recovery, and battery guidance: see `docs/BACKGROUND.md`.
