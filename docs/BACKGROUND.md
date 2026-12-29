# NODEVA Always-On Background Server

Added on top of Phase 5 (app 0.6.0). Audit first: the foreground
service, persistent notification with Stop, `START_STICKY`, opt-in
wake lock, and battery text already existed. This change closes the
gaps: Restart, boot auto-start, was-running recovery, notification
status/IP/services/uptime, and background controls in the UI.
The UI stays Kotlin Views (the brief mentioned Compose; migrating
the whole UI for this feature has no measured benefit and would
risk Phase 1–5 screens — the service contract is UI-agnostic).

## Architecture

- `ServerService` (Kotlin foreground service, type `dataSync`) owns
  the server lifecycle. The Rust Axum/Tokio engine runs on its own
  threads via JNI and never depends on an Activity.
- Opening, minimizing, or closing the dashboard only sends intents
  to the service and reads status. Swiping the app from Recents
  (`onTaskRemoved`) does not stop the server.
- Decisions are pure and unit-tested in `BackgroundPolicy.kt`
  (state machine, boot decision, recovery, backoff, notification
  text). `ServerService` performs side effects only.
- Duplicate starts are impossible through the state machine:
  START while STARTING/RUNNING/RESTARTING is a no-op. Restart from
  stopped is a plain start; stop clears the persisted
  desired-running flag before anything else.

## Persistent notification

Channel `nodeva_server` (IMPORTANCE_LOW, no badge, alert-once).
Shows running status, access URL (LAN IP when LAN is enabled,
loopback otherwise), active services, and uptime. The ticking
elapsed time is the system chronometer (`setUsesChronometer`), so
there is no per-second `notify()` and no polling loop; the text
refreshes only on state, network, or thermal changes.
Actions: **Restart** and **Stop server**. Tap opens the dashboard.

## Lifecycle and recovery

- Persisted `desired_running` (committed synchronously) records
  "the user had the server running". It is set on user start and
  cleared only on user stop.
- Process killed while running → `START_STICKY` recreation with a
  null intent → resurrects only if `desired_running` and setup are
  complete. A user-stopped server never resurrects.
- Engine start failure → bounded retries (5 s, 15 s, 45 s), then a
  loud error notification and service stop. No restart loop. The
  error is also shown on the Overview background section.
- Stop/restart during a retry cancels it via a generation counter.

## Auto-start after boot (opt-in, default OFF)

Toggle: Overview → Background operation, or Settings.
`BootReceiver` handles `BOOT_COMPLETED` and `MY_PACKAGE_REPLACED`
(app update). It is not `directBootAware`: config and the Keystore
key are credential-encrypted, so auto-start happens after first
unlock, by design.

Platform limits, handled not hidden:

- Android 12+ restricts FGS starts from the background.
  `BOOT_COMPLETED` is exempt on many versions, but Android 15 bars
  `dataSync` FGS starts from boot receivers for apps targeting it,
  and OEM battery managers may defer/drop the broadcast.
- On refusal (`ForegroundServiceStartNotAllowedException` or OEM
  variant) NODEVA posts a **tap-to-start notification** on the
  `nodeva_alerts` channel. The tap is a user-initiated foreground
  start, which Android allows.
- Android 15 also time-limits `dataSync` FGS for apps targeting
  API 35. NODEVA currently targets API 34; raising the target
  needs a deliberate FGS-type review, recorded here so it is not
  done blindly.

## Battery and Doze

- No wake lock by default. "Keep CPU awake" remains opt-in,
  bounded to 24 h per start, released on stop. Screen-off serving
  normally works without it; it exists for OEMs that freeze the
  CPU aggressively.
- No background polling: UI polls only while resumed; notification
  uptime is the system chronometer; network changes are
  event-driven via `ConnectivityManager` callback.
- Battery guidance in Overview/Settings explains why exemption
  helps and opens the official system settings page
  (`ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS`). NODEVA does not
  request `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` and never changes
  the setting itself.
- Doze may still defer network access on some devices when not
  exempt. Uninterrupted operation is **not promised** on every
  device or manufacturer.

### OEM notes (general guidance, verify on your device)

- Xiaomi/HyperOS, Oppo/ColorOS, Vivo, Huawei: enable Autostart for
  NODEVA and set Battery to Unrestricted, or boot start and
  screen-off serving will be killed.
- Samsung One UI: add NODEVA to "Never sleeping apps".
- Pixel/stock: battery exemption is usually enough.

## Permissions added in 0.6.0

- `RECEIVE_BOOT_COMPLETED` — only for the opt-in auto-start toggle;
  the receiver does nothing when the toggle is off.
- Everything else unchanged: INTERNET, ACCESS_NETWORK_STATE,
  FOREGROUND_SERVICE, FOREGROUND_SERVICE_DATA_SYNC,
  POST_NOTIFICATIONS, WAKE_LOCK (opt-in use). Still no storage
  permission, still no battery-exemption request permission.

## Reliability test checklist (device — pending Ariiq's phone)

VM tests cover the state machine, boot decision, recovery flag,
backoff, and notification text (`scripts/test-background-policy.sh`)
plus the full Rust suite. These device scenarios are **not** yet
verified and must not be claimed until run on hardware:

- [ ] Start server, minimize app, browse from another device.
- [ ] Lock screen 30+ min, browse again (with/without exemption).
- [ ] Switch to other apps, return: dashboard shows running, no restart.
- [ ] Swipe NODEVA from Recents: server keeps serving.
- [ ] Idle overnight: check uptime/notification, battery drain.
- [ ] Wi-Fi off/on: notification IP updates, server reachable at new IP.
- [ ] Reboot with auto-start ON: server starts after unlock, or
      tap-to-start notification appears and works.
- [ ] Reboot with auto-start OFF: server stays stopped.
- [ ] Kill process (force-stop excluded — that is a user stop):
      sticky recovery or clear error, no duplicate instances.
- [ ] Notification Restart and Stop actions work from lock screen.
- [ ] Reopen NODEVA while running: single instance, correct uptime.
