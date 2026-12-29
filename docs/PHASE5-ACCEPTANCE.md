# NODEVA Phase 5 — Acceptance (engine part, draft)

Scope of this draft: Rust engine + benchmark only (`engine/**`,
`docs/PERFORMANCE.md`, `docs/DEPENDENCY-AUDIT.md`, `scripts/bench*`).
Android UI / Lite toggle / thermal push wiring and the final APK are
the Android child's part; web UI untouched.

## Contract delivered

- [x] Optional config section, old configs unchanged:
  `"perf": {"lite_mode": bool, "worker_threads": usize (0=auto),
  "transfer_buffer_kib": usize (0=auto),
  "diagnostics_interval_secs": u64, "log_level": "info"|"warn"|"error"}`
  — all default safely (`engine/src/perf.rs`, validated in
  `Config::validate`; invalid `log_level` rejected).
- [x] `GET /api/v1/diagnostics` (auth required; reachable even with
  the `api` service stopped, like service control) and the same
  payload as `diagnostics` field in JNI `status_json` (present also
  when stopped, `engine_state: "stopped"`).
  Fields: `uptime_secs, engine_state, active_connections,
  active_transfers, active_services[], thread_count, open_fds,
  rss_bytes, cache{thumbnail_items, thumbnail_bytes,
  thumbnail_max_bytes}, sync_queue, thermal_level, lite_mode,
  effective{worker_threads, transfer_buffer_bytes,
  max_concurrent_transfers}, measured_vs_estimate`.
  Thread/FD/RSS measured from `/proc/self` on Linux/Android, `null`
  elsewhere. No per-service RAM (not measurable, not estimated).
  `sync_queue` = currently executing sync runs.
- [x] JNI `Java_com_nodeva_app_EngineBridge_nativeSetThermalLevel(level: jint) -> jstring`
  (Kotlin: `external fun nativeSetThermalLevel(level: Int): String`).
  Level stored process-globally (clamped 0..=6, applies at next start
  if pushed while stopped). Policy: level ≥2 → effective concurrent
  transfers `ceil(max/2)` min 1 (gates new acquires only, in-flight
  never killed); level ≥3 → sync scheduler ticks skipped (delayed)
  and thumbnails effectively off. Server never shuts down.
- [x] Lite mode effective policy: 1 worker thread, max 2 concurrent
  transfers, thumbnail cache caps /4, log warn+, scheduler tick
  300 s (×5) with at most one scheduled sync at a time, auto buffer
  64 KiB (normal auto 128 KiB), blocking pool 4 (normal 8).
- [x] Tokio workers from config (auto 2, Lite 1, clamp 1..=4);
  `max_blocking_threads` bounded 8/4 (Tokio default 512).
- [x] Transfer buffer configurable and actually used by download,
  media stream, website stream, file/dir copy, sync copy and sync
  hash. Default chosen from VM matrix (128 KiB; see PERFORMANCE.md).
- [x] Version bumped to 0.5.0 (`engine/Cargo.toml`).

## Audit fixes (verified, not speculative)

- **Deadlock in `start_server` (pre-existing, found by the new
  repeated start/stop test):** it called `status_json()` while still
  holding the `SERVER` mutex; `status_json` re-locks it, so
  `start_server` — and therefore Android `nativeStart` — hung
  forever even though the server itself ran. Fixed by dropping the
  guard first. `cloud_json` also no longer holds the `SERVER` lock
  during a synchronous dry-run scan.

- Session store was unbounded → cap 256, expired pruned on create,
  earliest-expiring evicted.
- Login rate-limiter IP map was unbounded → cap 1024 IPs.
- Argon2 login verification blocked an async worker → bounded
  blocking pool.
- `status_json`/HTTP status cloned the website list 3× per call →
  one snapshot; logs serialized in place instead of cloning ≤512
  entries; `find_root`/`find_media_root` clone only the matched root
  (was: whole vec per file request); directory copy reuses one
  buffer for the whole tree (was: allocation per file); comparator
  no longer clones the invalid-path list twice.
- Already bounded and left alone: logs 512, service events 512,
  transfer history 64, sync history 50, pairs 64, nonces 1024,
  thumbnail cache items+bytes, media scan 10k/5k, sync scan 50k,
  manifest 200k, JSON bodies 64 KiB, connections semaphore.
- Not changed on purpose: per-file `sync_all` + hash verify in sync
  copy (durability/integrity; it is why small-file sync is slow —
  measured and documented, not weakened), Argon2 parameters,
  release profile (`opt-z`, LTO, codegen-units 1, panic abort,
  strip), CloudManager whole-state clone on mutation (bounded state,
  rollback semantics; refactor risk > gain).
- tokio features `signal` + `macros` removed (grep-verified unused).

## Benchmarks

Baseline before code changes, same workload after; buffer and
worker matrices; all VM-labelled with raw JSON in `docs/perf/`.
Summary and honest limits: `docs/PERFORMANCE.md`.
Dependency audit: `docs/DEPENDENCY-AUDIT.md`.

## Tests

New `engine/tests/phase5.rs`: old-config compatibility, diagnostics
auth+shape+status field, thermal policy (≥2 halve, ≥3 thumbnails
off + scheduler delayed, restore, push-while-stopped), Lite
effective policy, repeated start/stop ×5, rapid service toggle ×20,
concurrent transfer limit + cancel/slot release (manager + HTTP),
RSS growth bound during 256 MiB of downloads.
Full `cargo test --release`: **92 passed, 0 failed** (59 unit +
10 phase3 + 16 phase4 + 7 phase5). One phase3 assertion updated for
the version bump (0.4.0 → 0.5.0). Android arm64 lib builds and
exports `Java_com_nodeva_app_EngineBridge_nativeSetThermalLevel`.

## Pending (not claimed)

- Final APK build + on-device verification (Android child).
- Device RSS/CPU/battery/thermal/24 h soak numbers and procedure:
  `docs/PERFORMANCE.md` bottom section.
- SAF-root sync speed on a real provider.

## Final packaging (parent verification, 2026-12-28)
- Universal APK built with scripts/build-apk.sh (cargo 3 ABI -> kotlinc -> aapt2 -> d8 -> zipalign -> apksigner): versionCode 5 / 0.5.0, minSdk 26, targetSdk 34, 6 permissions, debug-signed v2+v3 verified. Kotlin compile therefore machine-verified in final build.
- ABI-specific APKs also produced and apksigner-verified: arm64-v8a 2,688,552 B; armeabi-v7a 2,491,946 B; x86_64 2,713,125 B. Universal 4,450,037 B (Phase 4 universal was 4,392,693 B; +57 KB for diagnostics/Lite/thermal). All far below 15 MB target.
- R8: not applied (manual pipeline, d8 only; no Gradle). Kotlin runtime dominates dex (5,007,540 B uncompressed). Recorded honestly; ABI split is the size lever delivered.
- Not tested on Ariiq's phone. Device RAM/CPU/battery/thermal/24h numbers remain pending per PERFORMANCE.md procedure.
