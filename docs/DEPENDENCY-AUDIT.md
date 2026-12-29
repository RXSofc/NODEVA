# NODEVA Dependency Audit — Phase 5

Engine crate `nodeva-engine` v0.5.0. Measured with `cargo tree`
(cargo-bloat is not installed on this VM, so per-crate `.text`
attribution is not claimed; size impact is given as subtree size +
whole-artifact sizes).

## Tree size

- Host target: **69 unique crates** in the normal tree including
  `nodeva-engine` itself (68 dependencies), after the Phase 5
  feature trims below (was 71).
- `aarch64-linux-android`: **77 unique** (was 79) (adds `jni`, `jni-sys` ×2,
  `jni-sys-macros`, `cesu8`, `combine`, `thiserror`, `syn`; drops
  host-only `cpufeatures`).
- **No duplicate versions** (`cargo tree --duplicates` is empty).
- `Cargo.lock` has 96 `[[package]]` entries (includes dev/build-only; was 98).

## Artifact sizes (existing Phase 4 APK, before Phase 5 rebuild)

| Artifact | Bytes |
|---|---|
| `build/nodeva.apk` (3 ABIs, debug-signed) | 4,392,693 |
| `libnodeva_engine.so` arm64-v8a | 2,148,800 |
| `libnodeva_engine.so` armeabi-v7a | 1,377,180 |
| `libnodeva_engine.so` x86_64 | 2,542,512 |
| Standalone binary v0.4.0 (host, release) | 1,803,864 |
| Standalone binary v0.5.0 (host, release) | 1,834,568 |

Phase 5 added ~31 KB to the host binary (diagnostics, perf policy,
thermal; after the tokio feature trim) — no new dependencies.
Rebuilt arm64 `.so` (engine only, for symbol verification):
2,178,984 bytes (+30,184 vs Phase 4), `nativeSetThermalLevel`
exported. Final APK size is the Android child's build; not rebuilt
here.

## Direct dependencies

Subtree = unique crates in that dependency's normal subtree
(including itself), host target.

| Crate | Version | Purpose | Subtree | Alternative / verdict |
|---|---|---|---|---|
| axum | 0.8.9 | HTTP routing/middleware on hyper/tower | 50 | The tree bulk. Hand-rolling HTTP on hyper directly would cut tower/serde_urlencoded etc. but lose routing/middleware correctness; not worth the risk for a LAN server. Keep. |
| tokio | 1.55.1 | Async runtime, TCP, fs, timers, sync | 13 | Required by axum/hyper. Features trimmed (below). Keep. |
| serde | 1.0.230 | Config/API (de)serialization, derive | 7 | Hand-rolled JSON parsing would be a security liability. Keep. |
| serde_json | 1.0.157 | JSON values for API/diagnostics/state | 5 | Same. Keep. |
| argon2 | 0.5.3 | Argon2id password hashing (OWASP profile) | 15 | Security-critical; no hand-rolled alternative. Its 19 MiB work area dominates idle RSS (see PERFORMANCE.md) — deliberate. Keep. |
| rand | 0.8.8 | Session/CSRF tokens, transfer ids, opaque ids | 8 | Could use `getrandom` directly (already transitive) and drop rand's distribution machinery; small win, touches token generation — deferred, not done blind in Phase 5. Keep for now. |
| futures-util | 0.3.34 | Stream combinators for response bodies | 10 | Already required by axum/tower; direct use avoids re-implementing stream adapters. Keep. |
| tokio-util | 0.7.20 | `ReaderStream` for file/media/site streaming | 16 | One type used. Replacing with a hand-written `Stream` over `AsyncRead` is feasible (~40 lines) and would drop the subtree overlap; deferred — streaming correctness (Range/cancel) is load-bearing and tested as-is. |
| libc (unix) | 0.2.192 | `statvfs` free-space check for sync dest | already transitive via mio/getrandom/errno | Zero marginal cost. Keep. |
| jni (android) | 0.21.1 | JNI bridge + SAF callbacks | android-only (+8 crates) | Required for the Android shell. Keep. |
| libc (dev) | 0.2.192 | Test-only `utimensat` | dev only | Not in shipped artifact. Keep. |

Maintenance/security: all direct deps are current major lines
(axum 0.8, tokio 1.x, serde 1.x, argon2 0.5, jni 0.21) with no
duplicate versions to patch twice. No dependency was added in
Phase 5; SHA-256 remains in-tree (Phase 4 decision: `sha2`/`blake3`
not in the offline registry cache).

## Feature trims applied in Phase 5

- tokio `signal` feature removed: no `tokio::signal` use anywhere in
  `engine/src` (grep-verified); drops `signal-hook-registry` from
  the tree.
- tokio `macros` feature removed: no `#[tokio::main]`/`#[tokio::test]`
  anywhere (runtime is built manually in `lib.rs`); drops
  `tokio-macros`. Tree 71 → 69 unique crates (host). Verified by
  full compile + `cargo test --release`.
- Kept, all grep-verified in use: `rt-multi-thread`, `net`, `time`,
  `sync`, `fs`, `io-util`.
- serde `derive` is load-bearing (config/state structs). axum
  default features include `form`/`query`/`tracing`/`matched-path`;
  trimming axum defaults was **not** attempted blind — it changes
  extractor behaviour and needs its own test pass.

## Release profile evaluation

Existing profile kept unchanged:

```toml
[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

Rationale: this is a size-sensitive phone binary; `opt-z` + LTO +
single codegen unit + strip already produced a 2.1 MB arm64 `.so`
and a 4.2 MB 3-ABI APK. `panic = "abort"` matches the JNI boundary
(a panic must never unwind into the JVM). Switching to `opt-level=3`
would trade APK size for loopback throughput the phone's Wi-Fi
cannot use; not done. The one real cost of this profile is build
time (release test builds take minutes), which is a developer
inconvenience, not a user cost.
