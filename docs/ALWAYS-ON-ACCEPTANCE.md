# NODEVA Always-On — Acceptance (0.6.0)

Built on Phase 1–5 without rebuild. Audit found FGS + Stop
notification + START_STICKY + opt-in wake lock already present;
this increment adds Restart, boot auto-start, was-running
recovery, richer notification, and background UI controls.
Full design and OEM guidance: `docs/BACKGROUND.md`.

| Requirement | Status |
|---|---|
| FGS owns lifecycle; Rust engine independent of Activity | Done (code) — pending device test |
| Minimize / lock screen / close dashboard keeps serving | Done (code) — pending device test |
| Persistent notification: status, LAN IP/URL, services, uptime | Done — chronometer uptime, event-driven updates |
| Notification quick actions Stop + Restart | Done |
| Controlled start/stop/restart, duplicate-instance guard | Done — state machine unit-tested |
| Process recreation recovery (was-running flag) | Done (code) — pending device test |
| Bounded retry backoff, no restart loop | Done — 5/15/45 s, then loud error |
| Boot receiver, toggle default OFF | Done — BOOT_COMPLETED + MY_PACKAGE_REPLACED |
| FGS-start refusal → tap-to-start fallback | Done (code) — pending device test |
| Battery guidance UI → official settings page | Done — no exemption permission requested |
| Background operation status in UI | Done — Overview + Settings |
| Wake lock opt-in only, bounded, explained | Done (unchanged from Phase 5) |
| Manifest: dataSync type, FGS_DATA_SYNC, POST_NOTIFICATIONS, RECEIVE_BOOT_COMPLETED | Done — verified in built APK |
| Reliability scenarios on hardware | **Pending Ariiq's phone** — checklist in BACKGROUND.md |
| Uninterrupted operation guarantee | **Not promised** — Android/OEM may kill; recovery is best-effort |

## Verification actually run (VM, 2026-12-28)

- `scripts/test-background-policy.sh`: **22 passed, 0 failed**
  (duplicate-start guard, stop/restart semantics, boot decision
  incl. FGS-refusal fallback, recovery flag, backoff bounds,
  uptime format, notification content).
- `cargo test --release`: **92 passed, 0 failed** (59 unit +
  10 + 16 + 7 integration; Phase 1–5 intact).
- `scripts/build-apk.sh`: exit 0, Kotlin compile clean, 3 ABI
  Rust libs, apksigner v2+v3 verified, badging
  `com.nodeva.app` versionCode 6 / 0.6.0, minSdk 26, targetSdk 34.
- Manifest in built APK inspected: ServerService
  `foregroundServiceType=dataSync`, BootReceiver exported with
  BOOT_COMPLETED + MY_PACKAGE_REPLACED, 7 permissions, no storage
  permission, no battery-exemption permission.
- arm64-specific APK packaged and signature-verified.

## Known limitations

- Not tested on Ariiq's phone at all: boot start, OEM kill
  behavior, screen-off serving, notification actions on lock
  screen, and battery drain are pending the BACKGROUND.md
  checklist. Screenshot/device results are the final proof.
- Auto-start runs after first unlock (credential-encrypted
  storage), not in direct-boot.
- Android 15 dataSync FGS limits apply when targetSdk rises to
  35; deliberate review needed before that bump.
- Debug-signed sideload only; HTTP on LAN unchanged.
- UI remains Kotlin Views, not Compose (no measured benefit to
  migrating for this feature; service contract is UI-agnostic).
