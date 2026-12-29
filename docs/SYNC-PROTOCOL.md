# NODEVA Sync Protocol (Phase 4, for future clients)

How a future client (desktop companion, second phone, script) talks
to the Personal Cloud service. In Phase 4 the engine syncs two roots
**on the same device** (path or SAF roots); this document fixes the
wire contract so a remote client can later drive the same pairs and
exchange manifests without a redesign. It does not describe a
peer-to-peer transport — none exists yet, and none is faked.

## 1. Authentication

Same as the rest of `/api/v1/*` (see `docs/API.md`):

- `POST /api/v1/auth/login` `{username, password}` →
  `{ok, token, csrf_token, username}` + `nodeva_session` cookie.
- API clients send `Authorization: Bearer <token>` (no CSRF header
  needed). Cookie clients must send `X-CSRF-Token` on every mutation.
- All cloud routes additionally require the `cloud` service to be
  running; disabled/stopped answers `503 service_disabled` /
  `service_stopped`. Unknown routes and errors always use the
  `{error:{code,message}}` envelope; branch on `code`, not `message`.

### Replay protection (sensitive mutations)

`POST /api/v1/sync/pairs/{id}/start`,
`POST /api/v1/sync/conflicts/{id}/resolve` and
`DELETE /api/v1/sync/pairs/{id}` accept:

```
X-Nodeva-Nonce: <unique random string, ≤128 chars>
X-Nodeva-Timestamp: <unix seconds>
```

When sent, both are enforced: timestamp within ±300 s of the engine
clock (`stale_timestamp` otherwise), nonce single-use inside the
window (`nonce_reuse` on replay; the cache is bounded at 1024 live
nonces and fails closed with `nonce_cache_full`). Sending only one
header is `400 invalid_nonce`. If the engine config sets
`cloud.require_nonce: true`, omitting them is `400 nonce_required`.
Clients **should** always send them; the default keeps simple local
scripts working behind auth + CSRF.

## 2. Pair selection

```
GET    /api/v1/cloud/status          service state, paused, active runs
POST   /api/v1/cloud/pause|resume    pause-all (cancels active runs) / resume
GET    /api/v1/sync/pairs            list pairs
POST   /api/v1/sync/pairs            create (201)
PATCH  /api/v1/sync/pairs/{id}       partial update (id/last_* are engine-owned)
DELETE /api/v1/sync/pairs/{id}       delete pair + its manifest (history kept)
```

Pair object (ids are opaque; root refs are ids from
`GET /api/v1/roots`, never paths):

```json
{
  "id": "9f2c…", "name": "Photos backup",
  "source_root_id": "root-a", "dest_root_id": "root-b",
  "direction": "to_nodeva | from_nodeva | two_way",
  "enabled": true,
  "conflict_policy": "ask | keep_local | keep_remote | keep_both | newest",
  "deletion_policy": "never | propagate",
  "network_requirement": "wifi_only | unmetered | any | local_only",
  "schedule": "manual | 30m | 1h | 6h | daily",
  "last_sync_at": 1767000000, "last_status": "ok"
}
```

Sides: A = `source_root_id`, B = `dest_root_id`. `to_nodeva` is
A→B, `from_nodeva` is B→A, `two_way` is both. `keep_local` = A wins,
`keep_remote` = B wins. Validation failures are `400 invalid_pair`
(or `403 read_only` when the direction writes to a read-only root,
`503 root_unavailable` for an unknown root id) and never partially
apply: pair mutations are persisted atomically and rolled back on
write failure.

## 3. Manifest exchange format

```
GET /api/v1/sync/pairs/{id}/manifest?offset=0&limit=200
→ { "entries": [ … ], "total": N, "offset": 0, "limit": 200 }
```

Entry (the last **verified** baseline for one relative path):

```json
{
  "path": "docs/report.pdf", "size": 12345, "mtime": 1767000000,
  "hash": "<sha256 hex>", "state": "synced", "version": 3,
  "a_size": 12345, "b_size": 12345,
  "a_mtime": 1767000000, "b_mtime": 1767000005
}
```

- `hash` is SHA-256 of the file content (streamed, 64 KiB chunks).
  Diverged entries (`state: diverged | kept_both |
  delete_suppressed`) additionally carry `a_hash`/`b_hash`.
- On disk each pair has `<data_dir>/cloud/manifests/<pair_id>.jsonl`:
  a header line `{"version":1,"pair_id":…,"updated_at":…}` then one
  entry per line. JSONL, not a database: no dependency, streamable,
  human-repairable. It contains no file contents, no absolute paths,
  no tree URIs, no secrets.
- A corrupt manifest aborts sync with `503 manifest_corrupt` and is
  **never overwritten**; deleting the file makes the next run a
  first sync (with conflict detection).
- A future remote client compares its own scan against this manifest
  exactly as the engine does (next section) and only transfers
  files whose hash it cannot match.

## 4. Change identification (staged comparator)

1. **Metadata scan** (bounded recursive: depth ≤ 32, ≤ 50 000 files,
   `truncated` flag beyond that; symlinks and invalid names are
   skipped and reported, `.nodeva-part` temps are stale-cleaned).
   Each file: relative path, size, mtime.
2. **Against the baseline**, per side: absent+baseline = deleted;
   present without baseline = added; size differs = changed;
   size+mtime equal = unchanged; size equal but mtime differs =
   **hash to confirm** (mtime is unreliable across SAF providers,
   FAT and clock changes).
3. **Hash only candidates**: both-added, both-changed, and the
   same-size/mtime-drift case. Unchanged files are never hashed.
4. **Renames**: deleted path + added path with equal size and hash
   equal to the baseline, other side unchanged → move on the other
   side. Anything doubtful falls back to copy + keep.
5. **Case collisions**: distinct paths folding to the same lowercase
   path become conflicts; they are never copied over each other.
6. **`newest`** only wins when mtimes differ by more than 2 s;
   inside that (clock skew) or delete-vs-modify it becomes a pending
   conflict instead of a guess.

## 5. Dry-run, transfer, confirm

```
POST /api/v1/sync/pairs/{id}/start   {"dry_run": true}
→ { "dry_run": true, "pair_id": …, "plan": {
      "add":     [{"path","side","size","reason"}…],
      "update":  […], "delete": […], "conflict": […],
      "skip":    […], "moves":  […],
      "truncated": false, "invalid": […] } }
```

Dry-run changes nothing on either root and writes no history.

```
POST /api/v1/sync/pairs/{id}/start
     {"confirm_deletions": false, "wait": false}
→ 202 { "ok": true, "run": {run_id, phase, files_done/total,
        bytes_done/total, current_file, added/updated/deleted/
        moved/skipped/conflicts/errors, status, messages} }
```

- Poll `GET /api/v1/cloud/status` (`active_runs`) or pass
  `"wait": true` to block until the run finishes (200 + final run).
- `POST /api/v1/sync/pairs/{id}/cancel` sets the cancel flag;
  copying stops at the next 64 KiB chunk, the temp is removed and
  the original is untouched.
- **Deletions** happen only when the pair's `deletion_policy` is
  `propagate` **and** the run carries `confirm_deletions: true`
  (the caller must have shown the dry-run plan first). Scheduled
  runs never confirm deletions. Default policy is `never`.
- **Transfer mechanics** (engine-internal, guaranteed to clients):
  stream to `<name>.nodeva-part` on the destination, verify its
  SHA-256 against the source hash, then atomically rename over the
  original (SAF: rename-swap with a `.nodeva-old` backup, copy
  fallback). The original is never deleted before the replacement
  is verified. Transient IO errors retry ≤ 3 times with exponential
  backoff (100 ms, 200 ms). Destination free space is checked first
  on path roots (`insufficient_storage`); SAF providers don't expose
  free space, so write failures surface as per-file errors with the
  temp cleaned up.
- **Confirm**: the manifest baseline is updated only for verified
  files (checkpointed every 100 ops and at the end, atomically).
  An interrupted run therefore leaves a consistent baseline; the
  next run re-detects whatever did not land. History (last 50 runs)
  is at `GET /api/v1/sync/history`.

A future remote client transfers file bytes through the existing
file API (`GET /api/v1/download/{id}`,
`POST /api/v1/upload?parent_id=…&name=…`, opaque ids) and then
re-runs the pair start to confirm; it must apply the same
temp-verify-replace discipline on its own side.

## 6. Conflict report & resolution

Conflicts are **never silently overwritten**. With policy `ask`
(or ambiguous `newest`, or a case collision) the file is skipped
and a pending conflict is recorded, surviving restarts:

```
GET /api/v1/sync/conflicts
→ { "conflicts": [{ "id", "pair_id", "path",
      "reason": "both_modified|both_added|delete_vs_modify|
                 case_collision|newest_ambiguous",
      "a_size","b_size","a_mtime","b_mtime","a_hash","b_hash",
      "detected_at" }…] }

POST /api/v1/sync/conflicts/{id}/resolve
     {"resolution": "keep_local | keep_remote | keep_both"}
```

`keep_both` keeps both originals and writes the A version on B as
`name (conflict YYYYMMDD-HHMMSS).ext` (UTC stamp, extension
preserved, never overwriting an earlier conflict copy). The same
naming applies when `conflict_policy: keep_both` resolves during a
run. Resolution is an explicit user decision, so a resolution that
deletes the losing side does not need `confirm_deletions`.

## 7. Scheduling & network

The engine ticks every 60 s **while the server process lives** and
starts due pairs (`schedule` interval elapsed since `last_sync_at`,
pair enabled, cloud running, not paused). It does not wake a dead
process — that is Android WorkManager's job in the UI layer, which
then calls the same start API. SAF provider change notifications
are not reliable, so there is no folder watching: detection is
scheduled or manual scan, stated plainly.

`network_requirement` is evaluated against `cloud.network_state`
in the engine config (`wifi|unmetered|metered|offline|unknown`,
supplied by Android, which can see the radio). `unknown` never
satisfies `wifi_only`/`unmetered`. `local_only` pairs need no
network. Manual starts are explicit user action and are not blocked
by the network requirement.
