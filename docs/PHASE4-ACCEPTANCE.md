# NODEVA Phase 4 — Acceptance Checklist

Honest status as of the Phase 4 build (versionCode 4 / 0.4.0). Legend:

- **Done** — implemented and verified in this workspace (build/tests/
  smoke named in the note).
- **Done (code)** — implemented and compiles, but end-to-end behaviour
  needs the app running on a real phone.
- **Pending device test** — can only be verified on Ariiq's phone.
- **Not done** — explicitly deferred; not hidden.

Nothing in the "Pending device test" rows should be quoted as working
until it has actually been run on the phone.

## Engine (pre-existing Phase 4 workstream, re-verified here)

| Criterion | Status | Note |
|---|---|---|
| `cloud` service, `/api/v1/cloud/status`, sync/pairs CRUD, start (dry_run/confirm_deletions/wait), cancel, manifest paginated, conflicts+resolve, history, pause/resume, replay nonce | Done | `cargo test --release` re-run after UI glue: all suites pass (incl. 16 phase4 integration tests) |
| Standalone smoke: login → roots → cloud status → create pair (201) → dry-run plan (add 2) → start wait (ok, added 2) → files on dest → manifest total 2 → conflicts [] → history → pause/resume → PATCH schedule → DELETE pair, dest files untouched | Done | Scripted against `nodeva-engine` on loopback with two path roots; dashboard HTML/JS served with Cloud tab |
| Live `network_state` update without restart | Done (code) | `CloudManager.network_state` is now a `Mutex<String>` with validated setter; scheduler + status read it per tick. Engine tests still pass |
| JNI cloud dispatch mirrors HTTP payloads | Done (code) | `cloud_json` in `lib.rs` + `nativeCloud`/`nativeSetNetworkState`; reads/CRUD work while cloud service stopped (owner-local), start/resolve require it running. Not exercised on device yet |

## Android

| Criterion | Status | Note |
|---|---|---|
| Cloud screen (Services → Personal Cloud): overview (service status, paused, pairs, pending conflicts, last sync, network, sandbox free space; SAF free space honestly "not reported"), active runs + progress + cancel, pause-all/resume | Done (code) | `MainActivity.cloudScreen/fillCloud`; progress refreshes via the existing 2 s visible-only poll, only when the run/conflict signature changes |
| Pairs list + create/edit: source/dest from existing roots, add SAF dir via existing picker, direction, conflict policy, deletion policy with destructive warning, network requirement, schedule, enabled | Done (code) | New SAF root needs a server restart before a pair can use it — stated in UI + toast |
| Manual sync: dry-run preview first (add/update/delete/conflict/move/skip counts + sample delete/conflict paths), deletions need explicit checkbox, then start | Done (code) | Same flow on web |
| Cancel run, pause all/resume, activity/history (added/updated/deleted/moved/skipped/conflicts/errors/bytes) | Done (code) | |
| Conflict resolution side-by-side (path, reason, both sides' size + mtime, keep A / keep B / keep both) | Done (code) | A = source root, B = dest root, labelled with root names |
| Remove pair without deleting files | Done | Confirm dialog says so; engine DELETE verified in smoke (dest files remained) |
| `data_dir` = app-private files dir in engine config | Done (code) | `Prefs.engineConfigJson`; cloud state/manifests never in shared sandbox |
| `cloud.network_state` from ConnectivityManager (wifi/unmetered/metered/offline/unknown), in start config + live push on network/capabilities change + after engine start | Done (code) | `CloudSupport.NetworkState`; existing `ACCESS_NETWORK_STATE`, no new permission |
| `cloud` in service list/settings/overview, vector icon, graphite identity, no emoji/gradient | Done (code) | `ic_cloud.xml` line icon; Phase 3 "fake toggle" note removed |
| Scheduled sync while foreground service lives (engine 60 s tick, min interval 30 m, network-gated, never auto-deletes, no extra Android polling/wake lock) | Done (code) | Scheduler itself is engine Phase 4; Android supplies network state + honest description text |
| WorkManager wake-up when process is dead | **Not done** | AndroidX not in manual toolchain (no Gradle). Documented stub interface + exact future wiring in `CloudSupport.kt`; UI text says scheduled sync needs the server running |
| SAF-root pair sync, picker grant persistence, notification during long sync, battery/OEM kill behaviour | Pending device test | Needs Ariiq's phone with real picked folders |
| Storage-exhaustion on device (SAF provider full / SD removed mid-sync) | Pending device test | Engine quota/write-failure cleanup is unit-tested; real SAF provider behaviour is not |
| versionCode 4 / versionName 0.4.0, same 6 permissions, no storage permission | Done | aapt2 link + badging verified; see APK row below |

## Web dashboard

| Criterion | Status | Note |
|---|---|---|
| Cloud tab: overview, pairs, create/edit policy form (roots from `/api/v1/roots`), pause/resume | Done | Served HTML/JS verified in standalone smoke; `node --check` passes |
| Manual start with dry-run preview, deletion checkbox gate, progress bar + cancel (polls 2 s only while tab active + page visible + run active) | Done (code) | |
| History + conflicts side-by-side + resolve (keep A/B/both) | Done (code) | |
| Sensitive mutations send replay nonce + timestamp; CSRF via shared `api()` | Done (code) | start/resolve/delete pair |
| No CDN, keyboard accessible (tablist arrow keys, labelled controls, focus to Sync button in plan), responsive (conflict sides stack ≤520 px) | Done (code) | Existing tab/dialog patterns reused |
| Browser does not sync client directories | Done | Stated in tab copy; no File System Access usage |

## Build & verification

| Criterion | Status | Note |
|---|---|---|
| `cargo test --release` | Done | All suites pass after glue changes |
| `node --check web/scripts/nodeva.js` | Done | |
| kotlinc + aapt2 compile/link | Done | Full app sources incl. `CloudSupport.kt`, `ic_cloud` |
| APK via `scripts/build-apk.sh` (3 ABI), apksigner verify, badging, permissions, size | Done | See final delivery numbers; debug-signed, sideload only |
| Phase 1–3 preserved | Done (code) | Additive changes only: new screen/tab/service entry; existing screens/endpoints untouched except service lists gaining `cloud` |

## Known limitations (Phase 4)

- Scheduled sync only while the server/foreground service runs; no
  WorkManager wake-up in this build (documented stub).
- Sync is between roots on this device only; no remote peer transport
  yet (`docs/SYNC-PROTOCOL.md` fixes the contract).
- SAF free space cannot be measured; destination-full on SAF surfaces
  as per-file errors with temp cleanup.
- A newly picked SAF folder joins the engine's roots only after a
  server restart (existing Phase 2 rule).
- Empty directories are not synced (files only).
- Debug-signed APK; plain HTTP on LAN; never port-forward.
- Not yet tested on Ariiq's phone: SAF pairs, long syncs, OEM battery
  behaviour, real conflict resolution on device.
