# NODEVA API (v1)

The versioned REST API served by the NODEVA engine (Rust/Axum) on the
phone. The web file manager uses exactly this contract; API clients
(scripts, future apps) should too. Phase 1 legacy endpoints under
`/api/*` still exist for compatibility — see the mapping table at the
end — but new code must use `/api/v1/*`.

Base URL: `http://<phone-ip>:<port>` (default port 8787). Plain HTTP on
the LAN in Phase 3; never port-forward this server to the internet.

Phase 3 adds the service manager, website hosting (`/sites/{slug}/`),
and the media library on top of the Phase 2 file manager contract.
Phase 4 adds the optional Personal Cloud sync service (`cloud`);
the client-facing sync contract is `docs/SYNC-PROTOCOL.md`.

## Conventions

- Request/response bodies are JSON (`application/json`) except upload
  (raw body) and download (file bytes).
- **File ids are opaque.** An `id` identifies a file, folder, or root;
  it is not a path and must never be parsed, constructed, or displayed
  as one. Clients keep their own breadcrumb stack of `{id, name}`.
  A root's `id` (from `GET /api/v1/roots`) can be used as `parent_id`,
  and listing without `parent_id` returns the roots themselves as
  folder entries.
- Timestamps are Unix seconds (`*_unix`). Sizes are bytes.
- Errors always have the shape:

```json
{ "error": { "code": "not_found", "message": "file not found" } }
```

  `code` is stable and machine-readable; `message` is for humans and
  may change. Clients must branch on the HTTP status / `code`, never
  on `message`.

## Authentication & CSRF

Two credential forms:

1. **Cookie session (browser).** `POST /api/v1/auth/login` sets an
   HttpOnly, `SameSite=Strict` session cookie. Because cookies are
   ambient authority, every mutating request (POST/PATCH/DELETE) made
   with cookie auth **must** send the CSRF token in the
   `X-CSRF-Token` header. The token is returned by login and by
   `GET /api/v1/session`; keep it in memory only, never in
   `localStorage`.
2. **Bearer token (API clients).** Login also returns `token`; send it
   as `Authorization: Bearer <token>`. Bearer requests are not ambient,
   so they do not need the CSRF header.

Sessions expire (12 h by default) and are revoked on logout. Login is
rate-limited per source IP (5 failures / 5 min → `429`).

Everything requires auth except `GET /api/v1/health`, the login page
assets, `POST /api/v1/auth/login`, and **public websites** under
`/sites/{slug}/` that the user explicitly marked `public: true`
(Phase 3, see Websites). Public sites are static files only — they
never grant API, file, media, or dashboard access.

### POST /api/v1/auth/login

```json
// request
{ "username": "admin", "password": "…" }
// 200 response (+ Set-Cookie: nodeva_session=…; HttpOnly; SameSite=Strict)
{ "ok": true, "token": "…", "csrf_token": "…", "username": "admin" }
```

`401 invalid_credentials` on wrong username/password (same response
either way), `429 rate_limited` when locked out.

### GET /api/v1/session

Returns the current session identity and a fresh copy of the CSRF
token, so a reloaded page can recover it from the cookie alone:

```json
{ "username": "admin", "csrf_token": "…" }
```

`401 unauthorized` when there is no valid session.

### POST /api/v1/auth/logout

Revokes the session and clears the cookie. Requires the CSRF header
when using cookie auth. Response: `{ "ok": true }`.

## Server

### GET /api/v1/health

Unauthenticated liveness probe.

```json
{ "status": "ok", "service": "nodeva", "version": "0.4.0", "uptime_secs": 1234 }
```

### GET /api/v1/status

Authenticated server status. Fields include `running`, `port`,
`lan_enabled`, `read_only`, `active_sessions`, `uptime_secs`,
`version`, request counters, storage summary, and (Phase 3) a
`services` array with the same shape as `GET /api/v1/services`.
Clients must tolerate additional fields. `read_only: true` means all
mutations are rejected server-side; UIs should hide/disable them.

### GET /api/v1/roots

Storage roots the user has granted (app sandbox folder, SAF-picked
folders, …):

```json
{ "roots": [
  { "id": "…", "name": "Shared", "kind": "sandbox",
    "read_only": false, "available": true }
] }
```

`kind` is informational (`sandbox`, `saf`, …). `available: false`
means the root is configured but currently unreachable (e.g. SAF
permission revoked or SD card removed); listing it returns
`503 root_unavailable`.

## Files

### GET /api/v1/files

List a folder, or the roots when `parent_id` is omitted.

| Query param | Meaning |
|---|---|
| `parent_id` | Folder/root id to list. Omit to list roots as folder entries. |
| `sort` | `name` (default), `size`, or `modified`. |
| `order` | `asc` (default) or `desc`. |
| `offset` | Entries to skip (default 0). |
| `limit` | Page size (default 100; server may cap it). |
| `q` | Case-insensitive name filter within this folder. |

```json
{
  "parent_id": "…",
  "entries": [
    { "id": "…", "name": "photo.jpg", "is_dir": false, "size": 183204,
      "modified_unix": 1767000000, "mime": "image/jpeg", "root_id": "…",
      "capabilities": { "rename": true, "delete": true, "move": true,
                        "copy": true, "write": false } }
  ],
  "total": 1, "offset": 0, "limit": 100
}
```

`total` is the full match count (after `q`), so clients can paginate
with `offset`/`limit` ("Load more"). `capabilities` is per-entry and
authoritative for UI affordances: `write` on a folder means uploads /
mkdir inside it are allowed; root entries and read-only locations
report mutation capabilities as `false`. Even so, the server re-checks
every mutation — capabilities are a hint, not a grant.

### GET /api/v1/files/{id}

Metadata for a single entry, same shape as one `entries[]` element.

### GET /api/v1/download/{id}

Streams the file bytes with `Content-Disposition: attachment` and the
entry's MIME type. HTTP `Range` requests are supported (`206 Partial
Content`) for resumable downloads and media seeking. Downloads are
tracked in the transfer list. Folders cannot be downloaded
(`400 not_a_file`); there is no zip-on-the-fly in Phase 2.

### POST /api/v1/upload?parent_id={id}&name={filename}

Raw-body streaming upload (no multipart). The body is streamed to a
temporary `.part` file and renamed into place on success; an
interrupted upload never leaves a corrupt file under the final name.
Existing files are never silently overwritten — the server picks a
suffixed name (`name (1).ext`, …) and reports it:

```json
{ "ok": true, "name": "photo (1).jpg", "bytes": 183204 }
```

Requires CSRF header (cookie auth). `403 read_only` when the server or
target folder is read-only, `413 too_large` past the configured cap
(2 GiB default), `400 invalid_name` for names containing path
separators or control characters. Uploads appear in the transfer list
while running.

### POST /api/v1/directories

```json
// request
{ "parent_id": "…", "name": "Holiday 2026" }
// 200/201 response: the created entry (same shape as entries[])
```

`409 already_exists` if the name is taken, `403 read_only`,
`400 invalid_name`.

### PATCH /api/v1/files/{id}

One endpoint, three actions:

```json
{ "action": "rename", "name": "new-name.txt" }
{ "action": "move",   "target_parent_id": "…" }
{ "action": "copy",   "target_parent_id": "…" }
```

Rename stays within the same folder. Move/copy target a folder or root
id; moving across roots is allowed (implemented as copy + delete when
the roots are different filesystems / SAF trees). The destination is
never silently overwritten (`409 already_exists`). Moving a folder
into itself or its own subtree is rejected (`400 invalid_target`).
Response: the resulting entry. Large copies run as transfers — poll
`GET /api/v1/transfers` for progress.

### DELETE /api/v1/files/{id}

Deletes a file, or a folder recursively. Roots themselves cannot be
deleted (`403 forbidden`). Response: `{ "ok": true }`.

## Transfers

### GET /api/v1/transfers

Active and recently finished uploads, downloads, and copies:

```json
{ "transfers": [
  { "id": "…", "kind": "upload", "name": "photo.jpg",
    "bytes_done": 90000, "total_bytes": 183204,
    "status": "running", "started_unix": 1767000000 }
] }
```

`kind` is `upload` | `download` | `copy`. `status` is one of
`queued`, `running`, `completed`, `failed`, `cancelled`. Clients
should poll (the web UI uses 1.5 s) **only while at least one transfer
is non-terminal**, to avoid burning battery on an idle phone.

### POST /api/v1/transfers/{id}/cancel

Requests cancellation of a queued/running transfer. Cancellation is
best-effort and asynchronous: poll the list until the status becomes
`cancelled` (or `completed` if it finished first). Partial upload
`.part` files are cleaned up. Response: `{ "ok": true }`;
`404 not_found` for unknown ids, `409 not_cancellable` for transfers
already in a terminal state.

## Logs

### GET /api/v1/logs

Recent activity from the engine's bounded in-memory ring (newest last,
capped server-side):

```json
{ "logs": [
  { "ts_unix": 1767000000, "level": "info", "service": "auth",
    "message": "login ok from 192.168.1.10" }
] }
```

`level` is `info` | `warn` | `error`. Logs never contain passwords or
tokens.

## Services (Phase 3)

NODEVA is six services on one engine/port: `file_server`, `websites`,
`media`, `api`, `cloud` (Phase 4, optional), `dashboard`. All default to enabled; the Android app
persists the enabled flags and hands them to the engine at start
(`services:{file_server,websites,media,api,cloud,dashboard:{enabled}}` in
the start config). Start/stop via the API takes effect immediately;
clients that also persist configuration (the Android app) save the
flag so the next server start agrees.

### GET /api/v1/services

```json
{ "services": [
  { "id": "media", "name": "Media",
    "description": "Direct-play media library",
    "enabled": true, "status": "running", "health": "ok",
    "active_connections": 1, "error": null,
    "config": { "thumbnails_enabled": false,
                "thumbnail_cache_max_items": 128,
                "thumbnail_cache_max_bytes": 8388608 } }
] }
```

`status` is `running` | `stopped` | `disabled` | `error` (clients must
tolerate additional values). `error` is `null` or a human-readable
string. `config` is service-specific and informational.

### POST /api/v1/services/{id}/start · POST /api/v1/services/{id}/stop

Starts/stops one service without restarting the engine. Requires auth
+ CSRF (cookie auth). Response: the updated service list (same shape
as `GET /api/v1/services`) or `{ "ok": true }` — clients should
re-`GET` the list either way. `404 not_found` for an unknown id.
Stopping `api`/`dashboard` stops those surfaces; the Android app can
always re-enable them locally (JNI does not depend on HTTP).

## Websites (Phase 3)

Static sites served from a folder the user chose, at
`/sites/{slug}/`. Definitions are persisted by the Android app
(`websites:[{id,slug,name,kind,path,tree_uri,enabled,public}]` in the
start config) and can be managed over the API:

- `kind: "path"` — a real folder on the phone (e.g. inside the app
  sandbox shared folder). This is the only kind the web dashboard can
  create, by typing an existing path.
- `kind: "saf"` — a folder picked in the Android app via
  `ACTION_OPEN_DOCUMENT_TREE` (persistable grant, served through the
  SAF fd bridge). A browser cannot open Android's picker, so SAF sites
  are created in the app; the API/dashboard can still edit
  name/slug/enabled/public and delete the definition.
- `slug`: `^[a-z0-9][a-z0-9-]{0,62}$`, no trailing hyphen, never a
  reserved route (`api`, `sites`, `assets`, `admin`, `health`), unique
  across sites (`409 already_exists` on conflict).
- `public: false` (default): the site requires the admin login.
  `public: true`: anyone who can reach the phone on the network can
  open it without login. Nothing else becomes public.

### GET /api/v1/sites

```json
{ "sites": [
  { "id": "site-…", "slug": "www", "name": "Sandbox site",
    "kind": "path", "path": "…/shared/www", "tree_uri": "",
    "enabled": true, "public": false }
] }
```

### POST /api/v1/sites

```json
{ "slug": "blog", "name": "Blog", "kind": "path",
  "path": "/storage/emulated/0/Android/data/com.nodeva.app/files/shared/blog",
  "enabled": true, "public": false }
```

`400 bad_request` for an invalid/reserved slug or a missing path,
`409 already_exists` for a taken slug. Requires auth + CSRF.

### PATCH /api/v1/sites/{id} · DELETE /api/v1/sites/{id}

PATCH accepts any subset of `{slug,name,kind,path,enabled,public}`
(omitted fields are unchanged; never send `path` for a SAF site unless
converting it). DELETE removes the definition only — the folder and
its contents are never deleted. Both require auth + CSRF;
`404 not_found` for an unknown id.

### GET /sites/{slug}/…

Serves the site's static files (`index.html` for the directory root).
Path traversal outside the site folder is rejected. Disabled sites
and unknown slugs return `404`. Non-public sites redirect/return
`401` without a session. Content types are by extension; there is no
server-side execution, no directory listing, and no write access.

## Media (Phase 3)

A read-only, direct-play library over the configured media roots
(start config `media_roots:[{id,name,kind,path,tree_uri,read_only}]`;
the sandbox shared folder is always included, picked SAF folders are
added in the Android app). No transcoding: a file plays only if the
client supports its codec.

### GET /api/v1/media

| Query param | Meaning |
|---|---|
| `q` | Case-insensitive name filter |
| `type` | `audio`, `video`, or `image` (omit for all) |
| `sort` | `name` (default), `size`, or `modified` |

```json
{ "items": [
  { "id": "…", "name": "song.mp3", "kind": "audio", "size": 5231200,
    "modified_unix": 1767000000, "mime": "audio/mpeg",
    "root_id": "shared", "relative": "music/song.mp3" }
], "total": 1 }
```

Media ids are opaque like file ids; `relative` is display-only.

### GET /api/v1/media/{id}/stream

Streams the original bytes with the entry's MIME type and HTTP
`Range` support (`206`) for seeking. Auth required. `404 not_found`
for an unknown id, `503 root_unavailable` if its root is gone.

### GET /api/v1/media/{id}/thumbnail

Thumbnail image **only when thumbnails are enabled** in Settings
(off by default to save CPU/RAM; cache bounded by
`thumbnail_cache_max_items` / `thumbnail_cache_max_bytes`, defaults
128 items / 8 MiB). When disabled or unavailable this returns
`404`/`501` and clients must show a placeholder — the dashboard
swaps in a vector icon. Auth required.

## Personal Cloud sync (Phase 4)

Optional service `cloud`: sync pairs between two existing shared
roots (path or SAF) on this device. Full client contract, manifest
format, comparator rules and conflict semantics:
`docs/SYNC-PROTOCOL.md`. Summary:

| Endpoint | Meaning |
|---|---|
| `GET /api/v1/cloud/status` | running/paused, pair count, pending conflicts, active runs (progress) |
| `POST /api/v1/cloud/pause` · `/resume` | pause-all (cancels active syncs) / resume |
| `GET/POST /api/v1/sync/pairs` | list / create pair (201) |
| `PATCH/DELETE /api/v1/sync/pairs/{id}` | partial update / delete pair + manifest |
| `POST /api/v1/sync/pairs/{id}/start` | body `{dry_run, confirm_deletions, wait}`; dry-run returns the plan and changes nothing; otherwise 202 + run (or 200 final run with `wait:true`) |
| `POST /api/v1/sync/pairs/{id}/cancel` | cancel the active run (per-chunk) |
| `GET /api/v1/sync/pairs/{id}/manifest?offset=&limit=` | paginated baseline entries |
| `GET /api/v1/sync/conflicts` | pending conflicts (never silently overwritten) |
| `POST /api/v1/sync/conflicts/{id}/resolve` | `{resolution: keep_local\|keep_remote\|keep_both}` |
| `GET /api/v1/sync/history` | last 50 runs |

Pair fields: `id` (opaque), `name`, `source_root_id` (side A),
`dest_root_id` (side B) — root ids from `GET /api/v1/roots` —
`direction` (`to_nodeva` A→B | `from_nodeva` B→A | `two_way`),
`enabled`, `conflict_policy`
(`ask` default | `keep_local` | `keep_remote` | `keep_both` |
`newest`), `deletion_policy` (`never` default | `propagate`),
`network_requirement` (`wifi_only` | `unmetered` | `any` |
`local_only`), `schedule` (`manual` | `30m` | `1h` | `6h` |
`daily`), plus engine-owned `last_sync_at` / `last_status`.

Guarantees: deletions only with `deletion_policy: propagate` **and**
`confirm_deletions: true` after a dry-run; copies stream via a
verified `<name>.nodeva-part` temp and atomic rename (original never
deleted before the replacement verifies); conflicts follow the
policy, `ask` records a pending conflict and skips the file.
Disabled/stopped `cloud` answers `503` on every route above.
Sensitive mutations (start/resolve/delete pair) accept replay
headers `X-Nodeva-Nonce` + `X-Nodeva-Timestamp` (enforced when sent;
required when config `cloud.require_nonce` is true).

Engine config additions: `data_dir` (app-private dir for
`cloud/state.json` + per-pair manifest JSONL; Android must set it),
`cloud: {sync_pairs: [...seed pairs...], network_state:
"wifi|unmetered|metered|offline|unknown", require_nonce: false}`.
Config pairs only seed the first run; afterwards the engine state
file is the source of truth and API CRUD mutates it atomically
(rollback on write failure).


## Error codes

| HTTP | `code` | Meaning |
|---|---|---|
| 400 | `invalid_name` | Name contains separators/control chars or is empty |
| 400 | `invalid_target` | Move/copy target is invalid (e.g. into own subtree) |
| 400 | `not_a_directory` | `parent_id` points at a file |
| 400 | `not_a_file` | Download attempted on a folder |
| 400 | `bad_request` | Malformed JSON / unknown action / bad query params |
| 401 | `unauthorized` | No/expired session |
| 401 | `invalid_credentials` | Wrong username or password |
| 403 | `forbidden` | Authenticated but not allowed (e.g. deleting a root) |
| 403 | `read_only` | Server or target location is read-only |
| 403 | `csrf_failed` | Missing/wrong `X-CSRF-Token` on a cookie-auth mutation |
| 404 | `not_found` | Unknown id |
| 409 | `already_exists` | Destination name already taken; nothing overwritten |
| 409 | `not_cancellable` | Transfer already finished |
| 413 | `too_large` | Upload exceeds the configured size cap |
| 429 | `rate_limited` | Login lockout window |
| 503 | `root_unavailable` | Root configured but unreachable (SAF revoked, …) |
| 503 | `busy` | Concurrency cap reached; retry shortly |
| 501 | `not_implemented` | Feature disabled/unavailable (e.g. thumbnails off) |
| 400 | `invalid_pair` / `invalid_resolution` | Bad sync pair fields / resolution value |
| 400 | `nonce_reuse` / `stale_timestamp` / `invalid_nonce` / `nonce_required` | Replay protection rejected a sensitive cloud mutation |
| 409 | `conflict` / `cloud_paused` / `pair_disabled` | Sync already running / cloud paused / pair disabled |
| 507 | `insufficient_storage` | Destination free space (path roots) below file size |
| 503 | `service_disabled` / `service_stopped` | That service (e.g. `cloud`) is off; routes gated |
| 503 | `manifest_corrupt` / `cloud_state_corrupt` / `truncated_scan` | Sync baseline/state unreadable (never overwritten) or scan hit its cap; sync aborted |
| 500 | `internal` | Unexpected server error (details in activity log) |

## curl examples

```bash
BASE=http://192.168.1.20:8787

# Login (save cookie + capture tokens)
curl -s -c cookies.txt -H 'Content-Type: application/json' \
  -d '{"username":"admin","password":"…"}' \
  $BASE/api/v1/auth/login
# -> {"ok":true,"token":"…","csrf_token":"…","username":"admin"}

CSRF=…   # csrf_token from the login response
TOKEN=…  # bearer token (alternative to cookie + CSRF)

# Status & roots (cookie auth, read-only: no CSRF needed)
curl -s -b cookies.txt $BASE/api/v1/status
curl -s -b cookies.txt $BASE/api/v1/roots

# List roots, then a folder (opaque ids from the previous response)
curl -s -b cookies.txt "$BASE/api/v1/files?sort=name&order=asc&limit=100"
curl -s -b cookies.txt "$BASE/api/v1/files?parent_id=ROOT_ID&q=photo"

# Upload (raw body; cookie auth needs the CSRF header)
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" \
  --data-binary @photo.jpg \
  "$BASE/api/v1/upload?parent_id=FOLDER_ID&name=photo.jpg"

# Same upload with bearer auth (no CSRF header)
curl -s -H "Authorization: Bearer $TOKEN" --data-binary @photo.jpg \
  "$BASE/api/v1/upload?parent_id=FOLDER_ID&name=photo.jpg"

# Download (Range-capable; -C - resumes)
curl -s -b cookies.txt -C - -o photo.jpg $BASE/api/v1/download/FILE_ID

# Mkdir / rename / move / copy / delete
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" \
  -H 'Content-Type: application/json' \
  -d '{"parent_id":"FOLDER_ID","name":"Holiday 2026"}' \
  $BASE/api/v1/directories
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" -X PATCH \
  -H 'Content-Type: application/json' \
  -d '{"action":"rename","name":"beach.jpg"}' \
  $BASE/api/v1/files/FILE_ID
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" -X PATCH \
  -H 'Content-Type: application/json' \
  -d '{"action":"copy","target_parent_id":"OTHER_FOLDER_ID"}' \
  $BASE/api/v1/files/FILE_ID
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" -X DELETE \
  $BASE/api/v1/files/FILE_ID

# Transfers: list + cancel
curl -s -b cookies.txt $BASE/api/v1/transfers
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" -X POST \
  $BASE/api/v1/transfers/TRANSFER_ID/cancel

# Phase 3: services, sites, media
curl -s -b cookies.txt $BASE/api/v1/services
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" -X POST \
  $BASE/api/v1/services/media/stop
curl -s -b cookies.txt $BASE/api/v1/sites
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" \
  -H 'Content-Type: application/json' \
  -d '{"slug":"blog","name":"Blog","kind":"path","path":"/storage/emulated/0/Android/data/com.nodeva.app/files/shared/blog","enabled":true,"public":false}' \
  $BASE/api/v1/sites
curl -s -b cookies.txt "$BASE/api/v1/media?q=song&type=audio&sort=name"
curl -s -b cookies.txt -r 0-1023 $BASE/api/v1/media/MEDIA_ID/stream -o part.bin

# Logs, health, logout
curl -s -b cookies.txt $BASE/api/v1/logs
curl -s $BASE/api/v1/health
curl -s -b cookies.txt -H "X-CSRF-Token: $CSRF" -X POST \
  $BASE/api/v1/auth/logout
```

## Legacy Phase 1 endpoints (`/api/*`)

Phase 1 used path-based endpoints. They remain available for
compatibility but are **deprecated**: paths leak the sandbox layout,
there is no pagination/search/capabilities, and errors use the old
flat shape `{ "error": "message" }`. New clients must use v1.

| Legacy | v1 equivalent | Notes |
|---|---|---|
| `POST /api/login` | `POST /api/v1/auth/login` | Legacy returns no `csrf_token` |
| `POST /api/logout` | `POST /api/v1/auth/logout` | |
| — (none) | `GET /api/v1/session` | New in v1 (CSRF recovery after reload) |
| `GET /api/health` | `GET /api/v1/health` | Same payload |
| `GET /api/status` | `GET /api/v1/status` | v1 adds `running` + root summary |
| — (single sandbox root) | `GET /api/v1/roots` | New in v1 (multi-root / SAF) |
| `GET /api/files?path=` | `GET /api/v1/files?parent_id=` | Path → opaque id; v1 adds sort/search/pagination/capabilities |
| `GET /api/download?path=` | `GET /api/v1/download/{id}` | Range supported in both |
| `POST /api/upload?path=&name=` | `POST /api/v1/upload?parent_id=&name=` | Raw body in both |
| `POST /api/mkdir` `{path,name}` | `POST /api/v1/directories` `{parent_id,name}` | |
| `POST /api/rename` `{from,to}` | `PATCH /api/v1/files/{id}` `{action:"rename",name}` | Legacy could also move via `to` path |
| — (none) | `PATCH … {action:"move"\|"copy"}` | New in v1 |
| `POST /api/delete` `{path}` | `DELETE /api/v1/files/{id}` | |
| — (none) | `GET /api/v1/transfers`, `POST /api/v1/transfers/{id}/cancel` | New in v1 |
| `GET /api/logs` | `GET /api/v1/logs` | Same payload shape |
