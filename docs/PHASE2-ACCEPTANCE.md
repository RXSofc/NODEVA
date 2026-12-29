# NODEVA Phase 2 — Acceptance Checklist

Honest status as of the Phase 2 build. Legend:

- **Done** — implemented and verified in this workspace (build/tests/
  syntax checks named in the note).
- **Done (code)** — implemented, but only verifiable end-to-end once
  the parallel engine/Android work is integrated; needs a real run.
- **Pending device test** — can only be verified on Ariiq's phone.
- **Not done** — explicitly out of scope or deferred; not hidden.

Nothing in the "Pending device test" rows should be quoted as working
until it has actually been run on the phone.

## API contract (`/api/v1/*`, see `docs/API.md`)

| Criterion | Status | Note |
|---|---|---|
| `POST /api/v1/auth/login` returns `{ok,token,csrf_token,username}` + session cookie | Done (code) | Engine built in parallel; web client consumes exactly this shape |
| `GET /api/v1/session` returns `{username,csrf_token}`; page reload recovers CSRF from cookie | Done (code) | Web boot flow implemented; needs integrated run |
| `POST /api/v1/auth/logout` revokes session | Done (code) | |
| Cookie-auth mutations require `X-CSRF-Token`; missing/wrong → `403 csrf_failed` | Done (code) | Web sends the header on every mutation incl. XHR upload; server enforcement is engine-side |
| Errors use `{error:{code,message}}` | Done (code) | Web renders `message`, branches on status; legacy flat shape tolerated |
| `GET /api/v1/status` + `GET /api/v1/roots` (`id,name,kind,read_only,available`) | Done (code) | Web status strip + root selector consume these |
| `GET /api/v1/files` with `parent_id/sort/order/offset/limit/q`, `{entries,total,offset,limit}`, roots-as-entries without `parent_id` | Done (code) | |
| Entry shape incl. `mime`, `root_id`, `capabilities{rename,delete,move,copy,write}` | Done (code) | UI affordances driven by capabilities + server `read_only` |
| `GET /api/v1/files/{id}`, `GET /api/v1/download/{id}` (Range) | Done (code) | Download is a plain link in the UI; Range is engine-side |
| `POST /api/v1/upload?parent_id=&name=` raw body, streamed, no silent overwrite | Done (code) | |
| `POST /api/v1/directories`, `PATCH /api/v1/files/{id}` rename/move/copy, `DELETE /api/v1/files/{id}` | Done (code) | |
| `GET /api/v1/transfers` + `POST /api/v1/transfers/{id}/cancel` | Done (code) | UI polls 1.5 s only while a transfer is active |
| `GET /api/v1/logs`, `GET /api/v1/health` | Done (code) | |
| Ids opaque: client never parses/displays them as paths; breadcrumb is a client `{id,name}` stack | Done | Verified by reading `web/scripts/nodeva.js`; ids only go into URLs/`parent_id` |
| Legacy `/api/*` still work and are documented as deprecated with a mapping table | Done (docs) | Mapping in `docs/API.md`; runtime behaviour is engine-side |

## Web file manager

| Criterion | Status | Note |
|---|---|---|
| Login page; session restore on load; logout | Done (code) | |
| Status strip: running / port / read-only / sessions | Done (code) | Defensive field handling (`running`, `active_sessions`/`sessions`) |
| Root selector + breadcrumb navigation | Done (code) | |
| Browse list: name, size, type, modified date | Done (code) | Type column hides on small screens, date on very small |
| Sorting via header click and select + order toggle, `aria-sort` | Done (code) | |
| Search (`q`, debounced, clear button) | Done (code) | Server-side filter within current folder |
| Pagination "Load more", page size 100, "Showing X of Y" | Done (code) | |
| Upload: file picker + desktop drag-and-drop, XHR per-file progress, sequential queue, per-file cancel | Done (code) | Dropped folders are reported and skipped (no folder upload) |
| Download via plain link | Done (code) | |
| Mkdir, rename (dialogs, not `prompt()`) | Done (code) | |
| Delete with confirmation dialog | Done (code) | |
| Move/copy with destination dialog (roots + folders in current directory + current folder) | Done (code) | Simple-but-real picker per brief; no deep destination browsing |
| Transfer list with progress bars + cancel; poll 1.5 s only while active | Done (code) | Polling stops on terminal states and on logout |
| Activity log (latest 30) | Done (code) | |
| Read-only: mutations hidden/disabled from `status.read_only` + capabilities | Done (code) | Server still re-checks; UI is not the security boundary |
| Keyboard accessible: real buttons, visible focus, aria-labels, native `<dialog>` | Done (code) | Upload label is focusable via visually-hidden input |
| Responsive mobile layout | Done (code) | Needs a real phone-browser check |
| No CDN/framework/emoji icons; inline SVG line icons | Done | Grep-verifiable in `web/` |
| NODEVA identity graphite/off-white/deep-green/amber; dark default, light via `prefers-color-scheme` + manual toggle | Done (code) | Toggle persists in `localStorage` (theme only, never tokens) |
| File names escaped: `textContent` everywhere, no `innerHTML` from server data | Done | Only `innerHTML` use is static SVG icon literals |
| CSRF token in JS memory only, refreshed via `/api/v1/session` | Done | |
| Embedded paths preserved: `web/index.html`, `web/styles/nodeva.css`, `web/scripts/nodeva.js` | Done | Matches engine `include_str!` paths |
| JS syntax valid | Done | `node --check web/scripts/nodeva.js` passes |

## Engine / Android (parallel workstreams — status from this checklist's scope)

| Criterion | Status | Note |
|---|---|---|
| SAF folder picking + persistable permission + root registration | Pending integration | Android workstream; design in `docs/ARCHITECTURE.md` |
| SAF fd bridge streaming (download/upload/copy through `ParcelFileDescriptor`) | Pending integration + device test | Provider behaviour varies; must be tested per storage type |
| Root `available:false` degradation (revoked permission, SD removed) | Pending device test | |
| Transfer manager registry, progress accounting, cancel cleanup of `.part` | Pending integration | |
| Cross-root move = copy + delete | Pending integration + device test | |
| Auth hardening: CSRF enforcement, rate limit, Argon2id, session expiry | Done (code) / pending integration | Phase 1 auth was unit-tested; v1 CSRF layer needs its own tests |

## Performance (targets, not guarantees)

| Criterion | Status | Note |
|---|---|---|
| Idle RAM < 40 MB on a 2 GB phone | Pending device test | Procedure: `docs/ARCHITECTURE.md` → Profiling |
| Small-workload RAM < 70 MB | Pending device test | Browse 500+ entries + 100 MB up/down while sampling |
| Release APK < 15 MB | Pending build measurement | Report the real `build/nodeva.apk` size; debug-signed for now |
| Minimal idle CPU (~0 between samples, no engine polling) | Pending device test | `adb shell top` + overnight soak |
| Foreground service survives screen-off / OEM battery saver | Pending device test | Record manufacturer + Android version either way |

## Documentation

| Criterion | Status | Note |
|---|---|---|
| `docs/API.md`: all v1 endpoints, auth/CSRF, error codes, curl examples, legacy mapping | Done | |
| `docs/ARCHITECTURE.md`: Phase 2 update (SAF fd bridge, transfer manager, security, limitations, profiling procedure) | Done | |
| `docs/PHASE2-ACCEPTANCE.md` (this file) with honest statuses | Done | |
| `README.md`: Phase 2 summary + build/install | Done | |

## Explicitly not in Phase 2

- Media server, website hosting, personal cloud (Phases 3–4).
- Resumable uploads (Range downloads already work).
- Folder download (zip-on-the-fly) and browser folder upload.
- TLS on LAN; Play Store release signing.
- Deep move/copy destination browsing beyond roots + current folder.

## Integration verification (2026-12-28, VM, parent agent)

- APK build: `scripts/build-apk.sh` exit 0; package `com.nodeva.app`
  versionCode 2 / versionName 0.2.0, minSdk 26, targetSdk 34,
  6 permissions (no storage permission), apksigner v2+v3 verified,
  3.6 MB, SHA-256 `1b656e5f0d0c770929e2a5399c284e12c1a10799e35db46cc3701fbf52821c07`.
- Rust unit tests: 27 passed, 0 failed.
- Rust smoke (standalone binary): 44/44 + 17/17 (auth/CSRF, files,
  upload conflict, Range, rename/copy/move/delete, transfers/cancel,
  transfer limit, idle timeout, read-only, legacy endpoints).
- Parent integration script: 12/12 — unauthorized 401, malformed JSON
  400, login+CSRF, 48 MB streaming download SHA-256 match, 4x
  concurrent downloads hash match, interrupted upload cleanup,
  forged opaque-id traversal 403, server terminate during upload +
  restart with data intact and stale `.part` cleaned at startup.
- Storage-exhaustion simulation was limited: the VM runs as root, so a
  read-only directory did not block writes (upload returned 201);
  write-error handling is covered by code path + oversize/timeout
  cleanup tests, not by a true full-disk test. Marked honestly.
- SAF runtime, Android UI, and low-end RAM/CPU remain **pending device
  test** on Ariiq's phone; nothing above proves on-device behaviour.
