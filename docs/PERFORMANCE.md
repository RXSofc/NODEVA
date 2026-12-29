# NODEVA Performance — Phase 5 (Rust engine)

> **VM measurements, not a phone.** Everything below was measured on
> Vexx's Linux VM (x86_64, 4 vCPU, loopback, page cache warm, release
> build) with `scripts/bench-phase5.py`. Loopback throughput numbers
> (GB/s range) say nothing about Wi-Fi on a real phone; they are only
> valid for comparing engine configurations against each other.
> Device/battery/thermal/24 h numbers are **pending** — procedure at
> the bottom.

Raw results: `docs/perf/baseline.json` (v0.4.0, before any Phase 5
code change), `docs/perf/after.json` (v0.5.0 default),
`docs/perf/after-lite.json`, `docs/perf/buffer-*.json`,
`docs/perf/worker{1,2}.json`, `docs/perf/lite.json`.

Reproduce:

```sh
cd engine && cargo build --release --bin nodeva-engine
python3 scripts/bench-phase5.py --binary engine/target/release/nodeva-engine \
    --label after --out docs/perf/after.json
# matrix example:
python3 scripts/bench-phase5.py --binary engine/target/release/nodeva-engine \
    --label buffer-64 --out docs/perf/buffer-64.json --skip-sync \
    --download-reps 8 --concurrent-downloads 4 \
    --extra-args="--transfer-buffer-kib 64"
```

Workload (identical baseline vs after): startup-to-health ×3
(includes Argon2 password hashing in the standalone `main()`), idle
RSS/threads/FDs, one 256 MiB download, then sync `wait=true` of
2000×4 KiB, 200×256 KiB, 4×32 MiB between two path roots.

## Baseline (v0.4.0) vs after (v0.5.0 default)

| Metric | Baseline 0.4.0 | After 0.5.0 | After Lite |
|---|---|---|---|
| Startup to health (ms, 3 runs) | 66.6 / 85.8 / 80.2 | 60.3 / 58.0 / 59.4 | 60.9 / 64.9 / 64.5 |
| Idle RSS | 23.09 MiB | 23.18 MiB | 23.11 MiB |
| Idle threads / FDs | 4 / 10 | 5 / 10 | 4 / 10 |
| Download 256 MiB (1 rep) | 2626 MiB/s, CPU 0.14 s | 2893 MiB/s, CPU 0.11 s | 617 MiB/s*, CPU 0.32 s |
| Download peak RSS | 23.32 MiB | 23.84 MiB | 23.25 MiB |
| Sync 2000×4 KiB | 19.31 s, CPU 1.75 s | 18.83 s, CPU 1.62 s | 19.28 s, CPU 1.73 s |
| Sync 200×256 KiB | 3.78 s, CPU 1.07 s | 3.68 s, CPU 1.01 s | 3.56 s, CPU 1.02 s |
| Sync 4×32 MiB | 2.41 s, CPU 2.26 s | 2.34 s, CPU 2.21 s | 2.56 s, CPU 2.34 s |
| Final RSS / threads | 25.82 MiB / 5 | 24.05 MiB / 5 | 23.32 MiB / 4 |

\* Single-rep loopback downloads are noisy; the 8-rep matrix below is
the reliable comparison (Lite there: 1695 MiB/s at its 64 KiB auto
buffer, 1 worker).

Honest reading:

- **Idle RSS ≈ 23 MiB is dominated by Argon2** (19 MiB memory
  parameter, allocated at login/hash and retained by the allocator).
  That is a security parameter, not waste; it is not reduced.
- Idle threads 4 → 5 in default mode: login Argon2 verification now
  runs on the bounded blocking pool instead of stalling an async
  worker; the pool thread stays alive. Lite (1 worker) is back to 4.
- **Sync time is fsync/hash-bound, not buffer-bound.** 2000 small
  files take ~19 s on this disk because every copied file is
  `sync_all`-ed before the atomic rename and hash-verified by
  re-reading. That durability/integrity behaviour is deliberate
  (Phase 4 contract) and was **not** weakened for a benchmark number.
  CPU time is only ~1.7 s of the 19 s; the rest is disk flush waits.
  On phone flash this will differ; measure on device (below).
- Final RSS after the full workload dropped ~1.8 MiB (bounded
  session/rate-limit stores, fewer clones) — small, real, not magic.

## Buffer matrix (download 8×256 MiB + 4 concurrent, VM loopback)

| Buffer | Single-stream | CPU | 4 concurrent | CPU | Peak RSS |
|---|---|---|---|---|---|
| 16 KiB | 272 MiB/s | 4.56 s | 523 MiB/s | 1.61 s | 23.9 MiB |
| 32 KiB | 688 MiB/s | 2.33 s | 1158 MiB/s | 0.96 s | 24.4 MiB |
| 64 KiB (old default) | 1681 / 1656 MiB/s | 1.33 / 1.22 s | 1847 / 1950 MiB/s | 0.62 s | 24.5 MiB |
| **128 KiB (new auto)** | **2195 / 2427 MiB/s** | **0.96 / 0.88 s** | **2600 / 2450 MiB/s** | **0.43 / 0.49 s** | 24.4 MiB |
| 256 KiB | 2567 MiB/s | 0.83 s | 3243 MiB/s | 0.36 s | 25.0 MiB |

Decision: auto default **128 KiB** (Lite auto 64 KiB). 128 KiB beats
64 KiB by ~35–45 % throughput at ~30 % less CPU with no measurable
RSS change; cost is +64 KiB RAM per concurrent transfer (+256 KiB at
the default max of 4). 256 KiB gains less and doubles that again.
On real Wi-Fi (tens of MiB/s) any of 64–256 KiB saturates the link;
the CPU saving is the part that matters for battery. Explicit
`perf.transfer_buffer_kib` is always respected (clamped 8–512 KiB).
The same buffer now drives download, media stream, website stream,
file copy, sync copy and sync hash (previously all hard-coded 64 KiB).

## Worker threads 1 vs 2 (128 KiB buffer, same matrix)

| Workers | Single | 4 concurrent | Idle threads | Idle RSS |
|---|---|---|---|---|
| 1 | 2448 MiB/s, CPU 0.87 s | 2604 MiB/s, CPU 0.41 s | 4 | 23.11 MiB |
| 2 (auto) | 2430 MiB/s, CPU 0.88 s | 2613 MiB/s, CPU 0.45 s | 5 | 23.20 MiB |

Loopback download is not worker-bound; 2 stays the auto default so a
slow SAF/JNI call or a sync scan cannot head-of-line block the API on
a real phone, Lite uses 1. Blocking pool is now bounded
(`max_blocking_threads` 8, Lite 4; Tokio default is 512): after the
4-concurrent matrix the process had 12 threads total
(main + engine + 2 workers + 8 blocking + …), which is the ceiling,
not a leak.

## Benchmark matrix (VM, as far as it goes)

| Scenario | State | Evidence |
|---|---|---|
| Stopped | diagnostics shape, measured proc stats | phase5 test `diagnostics_endpoint_auth_and_shape` |
| Idle | 23.1–23.2 MiB RSS, 4–5 threads, 10 FDs | baseline/after/lite JSON |
| File download | matrix above; peak RSS +~0.7 MiB over idle | buffer-*.json |
| Website / media stream | same buffer path as download (code-shared `ReaderStream` capacity); no separate VM number claimed | code audit |
| Sync small/medium/large | table above; fsync-bound | baseline vs after |
| Multi-transfer | 4 concurrent matrix; Lite rejects 2 of 4 with 503 `transfer_limit` (recorded in `lite.json`) | worker/lite JSON |
| Lite | 1 worker, max 2 transfers, 64 KiB buffer, log warn+, thumb caps /4, scheduler tick 300 s, ≤1 scheduled sync | `after-lite.json`, phase5 test |
| Thermal ≥2 / ≥3 | transfer limit halved; thumbnails off + scheduler delayed at ≥3; server never stops | phase5 test `thermal_policy_gates_transfers_and_thumbnails` |

## Targets vs actual

No numeric device targets were set before Phase 5, so none are
retro-invented here. What was required and is now true: measured
(not estimated) diagnostics, bounded everything found unbounded,
configurable buffer/workers with data-chosen defaults, Lite and
thermal policies enforced at acquire/tick/serve time, and a
reproducible bench script. APK/.so sizes are in
`docs/DEPENDENCY-AUDIT.md`.

## Pending on a real phone (do not claim until measured)

- Idle/active RSS and CPU on device, per-ABI, low-end hardware.
- Battery drain idle vs serving vs syncing; thermal behaviour under
  sustained transfer (does level ≥2/≥3 actually trigger, and does
  the policy help?).
- 24 h soak: RSS/FD/thread growth, scheduler behaviour, Doze/
  foreground-service survival.
- Wi-Fi throughput and latency with a real client; SAF-root sync
  speed (provider-dependent).

### Device measurement procedure

```sh
# RSS / PSS of the app process
adb shell dumpsys meminfo com.nodeva.app
# threads + fds + RSS of the engine process (same process on Android)
adb shell run-as com.nodeva.app cat /proc/self/status | grep -E 'Threads|VmRSS'
adb shell run-as com.nodeva.app ls /proc/self/fd | wc -l
# or simply poll the engine itself:
curl -H "Authorization: Bearer <token>" http://<phone>:<port>/api/v1/diagnostics
# CPU / wakeups / battery
adb shell dumpsys batterystats --charged com.nodeva.app
adb shell top -H -p <pid>
# profiling (Android Studio Profiler or simpleperf)
adb shell simpleperf record -p <pid> --duration 30
```

Compare stopped / idle / download / sync / Lite at each step, and
record the phone model + Android version with every number.
