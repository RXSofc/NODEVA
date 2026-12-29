package com.nodeva.app

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import org.json.JSONObject
import java.net.NetworkInterface
import java.util.concurrent.atomic.AtomicInteger

/**
 * Foreground service that owns the Rust engine lifecycle (always-on).
 *
 * The Kotlin FGS owns start/stop/restart; the Rust Axum/Tokio engine
 * runs on its own threads inside the .so and does not depend on any
 * Activity. Opening/closing/minimizing the dashboard never touches
 * the engine — the UI only sends intents to this service and reads
 * status. Decisions live in BackgroundPolicy (unit-tested); this
 * class performs the side effects.
 *
 * Honest limits: Android and OEM battery managers can still kill
 * the process. START_STICKY + the persisted desired-running flag
 * recover it when the platform allows; uninterrupted operation is
 * never promised.
 */
class ServerService : Service() {

    private var wakeLock: PowerManager.WakeLock? = null
    private var thermalHeld = false
    private var thermalListener: ((Int) -> Unit)? = null

    // Incremented on every stop/restart so a start thread sleeping
    // in recovery backoff abandons its retry when superseded.
    private val generation = AtomicInteger(0)

    @Volatile private var startedAtElapsedMs: Long = 0L
    @Volatile private var startedAtWallMs: Long = 0L

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        // Rust reaches SAF folders through SafBridge JNI callbacks;
        // it needs an application context before the engine starts.
        SafBridge.init(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                // User stop: clear desired state first so sticky
                // restart / boot recovery can never resurrect it.
                Prefs.setDesiredRunning(this, false)
                generation.incrementAndGet()
                setState(BackgroundPolicy.State.STOPPING)
                stopEngine()
                setState(BackgroundPolicy.State.STOPPED)
                Compat.stopForegroundRemove(this)
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_RESTART -> restartEngine()
            ACTION_REFRESH -> refreshNotification()
            ACTION_RECOVER -> recoverEngine()
            ACTION_START -> startEngine(userInitiated = true)
            else -> {
                // Null intent: sticky restart after process death, or
                // system recreation. Resurrect only if the user had
                // the server running when the process died.
                if (BackgroundPolicy.shouldRecover(
                        Prefs.desiredRunning(this), Prefs.isSetupDone(this)
                    )
                ) {
                    startEngine(userInitiated = false)
                } else {
                    stopSelf()
                    return START_NOT_STICKY
                }
            }
        }
        return START_STICKY
    }

    private fun setState(s: BackgroundPolicy.State) {
        state = s
        engineRunning = s == BackgroundPolicy.State.RUNNING
    }

    private fun recoverEngine() {
        if (BackgroundPolicy.shouldRecover(
                Prefs.desiredRunning(this), Prefs.isSetupDone(this)
            )
        ) {
            startEngine(userInitiated = false)
        } else {
            stopSelf()
        }
    }

    private fun restartEngine() {
        when (BackgroundPolicy.decide(BackgroundPolicy.Action.RESTART, state)) {
            BackgroundPolicy.Decision.NO_OP -> refreshNotification()
            BackgroundPolicy.Decision.START_ENGINE -> startEngine(userInitiated = true)
            BackgroundPolicy.Decision.RESTART_ENGINE -> {
                generation.incrementAndGet()
                setState(BackgroundPolicy.State.RESTARTING)
                createChannel()
                postForeground(buildNotification("Restarting…"))
                Thread {
                    stopEngine(keepForeground = true)
                    // startEngine re-checks the state machine; force
                    // the transition through STOPPED first.
                    setState(BackgroundPolicy.State.STOPPED)
                    startEngine(userInitiated = true)
                }.start()
            }
            else -> Unit
        }
    }

    private fun startEngine(userInitiated: Boolean) {
        // Duplicate-start guard (double tap, sticky restart racing a
        // manual start, boot + UI): never a second engine instance.
        if (BackgroundPolicy.decide(BackgroundPolicy.Action.START, state) !=
            BackgroundPolicy.Decision.START_ENGINE
        ) {
            refreshNotification()
            return
        }
        if (!Prefs.isSetupDone(this)) {
            Prefs.setLastBackgroundError(this, "Setup incomplete; server not started.")
            stopSelf()
            return
        }
        setState(BackgroundPolicy.State.STARTING)
        if (userInitiated) Prefs.setDesiredRunning(this, true)
        createChannel()
        postForeground(buildNotification("Starting…"))
        acquireWakeLockIfEnabled()
        acquireThermal()
        val gen = generation.get()
        Thread {
            var attempt = 0
            while (true) {
                attempt++
                val result = try {
                    EngineBridge.nativeStart(Prefs.engineConfigJson(this))
                } catch (e: Throwable) {
                    JSONObject().put("running", false)
                        .put("error", e.message ?: "native error").toString()
                }
                if (gen != generation.get()) return@Thread // superseded by stop/restart
                val json = try { JSONObject(result) } catch (e: Exception) { JSONObject() }
                if (json.optBoolean("running", false)) {
                    startedAtElapsedMs = SystemClock.elapsedRealtime()
                    startedAtWallMs = System.currentTimeMillis()
                    setState(BackgroundPolicy.State.RUNNING)
                    Prefs.setDesiredRunning(this, true)
                    Prefs.setLastBackgroundError(this, "")
                    NetworkState.pushToEngine(this)
                    ThermalMonitor.pushToEngine()
                    notifyNow(runningNotification())
                    return@Thread
                }
                val error = json.optString("error", "unknown error")
                val delay = BackgroundPolicy.retryDelayMs(attempt)
                if (delay == null || !Prefs.desiredRunning(this)) {
                    // Bounded retries exhausted: fail loudly, keep
                    // desired state so the UI can explain, but do
                    // not loop. User can start again manually.
                    setState(BackgroundPolicy.State.ERROR)
                    Prefs.setLastBackgroundError(this, error)
                    notifyNow(buildNotification("Failed: $error"))
                    releaseWakeLock()
                    releaseThermal()
                    Compat.stopForegroundRemove(this)
                    stopSelf()
                    return@Thread
                }
                notifyNow(buildNotification(
                    "Start failed ($error). Retrying in ${delay / 1000}s " +
                        "($attempt/${BackgroundPolicy.RETRY_DELAYS_MS.size})…"))
                try {
                    Thread.sleep(delay)
                } catch (e: InterruptedException) {
                    return@Thread
                }
                if (gen != generation.get() || !Prefs.desiredRunning(this)) return@Thread
            }
        }.start()
    }

    private fun stopEngine(keepForeground: Boolean = false) {
        try { EngineBridge.nativeStop() } catch (e: Throwable) { /* already down */ }
        engineRunning = false
        startedAtElapsedMs = 0L
        startedAtWallMs = 0L
        releaseWakeLock()
        releaseThermal()
        if (!keepForeground) {
            // Notification removal is the caller's stopForeground.
        }
    }

    private fun acquireWakeLockIfEnabled() {
        // Phase 5 battery audit stands: the FGS alone keeps the
        // process alive; a wake lock is opt-in (default off), only
        // while serving, bounded to 24 h per start, released on
        // stop/destroy. Screen-off serving usually works without
        // it; it exists for OEMs that freeze CPU aggressively.
        if (Prefs.wakeLock(this) && wakeLock?.isHeld != true) {
            val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "nodeva:server").apply {
                setReferenceCounted(false)
                acquire(WAKE_LOCK_MAX_MS)
            }
        }
    }

    private fun releaseWakeLock() {
        wakeLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
    }

    private fun acquireThermal() {
        if (thermalHeld) return
        thermalHeld = true
        ThermalMonitor.acquire(this)
        val listener: (Int) -> Unit = { _ ->
            if (engineRunning) refreshNotification()
        }
        thermalListener = listener
        ThermalMonitor.addUiListener(listener)
    }

    private fun releaseThermal() {
        thermalListener?.let { ThermalMonitor.removeUiListener(it) }
        thermalListener = null
        if (thermalHeld) {
            thermalHeld = false
            ThermalMonitor.release()
        }
    }

    override fun onDestroy() {
        // Process teardown without a user stop keeps desiredRunning
        // set, so sticky restart can recover. Only ACTION_STOP
        // clears it.
        generation.incrementAndGet()
        stopEngine()
        if (state != BackgroundPolicy.State.ERROR) {
            setState(BackgroundPolicy.State.STOPPED)
        }
        super.onDestroy()
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        // Swiping the app from Recents must not stop the server:
        // the FGS owns the lifecycle, not the task. Some OEMs kill
        // the process anyway; desiredRunning + START_STICKY is the
        // recovery path, documented in docs/BACKGROUND.md.
        super.onTaskRemoved(rootIntent)
    }

    private fun createChannel() {
        // No-op below API 26 (channels do not exist there).
        Compat.ensureChannel(
            this, CHANNEL_ID, "NODEVA server",
            NotificationManager.IMPORTANCE_LOW,
            "Shown while the NODEVA home server is running"
        )
    }

    private fun postForeground(notification: Notification) {
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(NOTIF_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        } else {
            startForeground(NOTIF_ID, notification)
        }
    }

    private fun notifyNow(notification: Notification) =
        Compat.notify(this, NOTIF_ID, notification)

    private fun uptimeSecs(knownStatus: JSONObject? = null): Long {
        val fromEngine = knownStatus?.optLong("uptime_secs", -1L) ?: -1L
        if (fromEngine >= 0) return fromEngine
        return if (startedAtElapsedMs > 0) {
            (SystemClock.elapsedRealtime() - startedAtElapsedMs) / 1000
        } else 0L
    }

    private fun runningNotification(knownStatus: JSONObject? = null): Notification {
        val text = BackgroundPolicy.notificationText(
            running = true,
            accessUrl = accessUrl(this),
            activeServices = activeServicesText(knownStatus),
            uptimeSecs = uptimeSecs(knownStatus)
        )
        return buildNotification(text.line, text.detail, title = text.title)
    }

    /** Names of currently active services, from the engine's Phase 3
     *  status/services JSON. Falls back to the persisted enabled set
     *  when the engine reply has no services array yet. */
    private fun activeServicesText(knownStatus: JSONObject? = null): String {
        val names = mutableListOf<String>()
        try {
            val status = knownStatus ?: JSONObject(EngineBridge.nativeStatus())
            val arr = status.optJSONArray("services")
                ?: JSONObject(EngineBridge.nativeServices()).optJSONArray("services")
            if (arr != null) {
                for (i in 0 until arr.length()) {
                    val svc = arr.getJSONObject(i)
                    val statusText = svc.optString("status").lowercase()
                    val active = statusText in setOf("running", "active", "ok", "healthy") ||
                        (svc.optBoolean("enabled", false) &&
                            statusText !in setOf("stopped", "disabled", "error", "failed"))
                    if (active) names.add(svc.optString("name", svc.optString("id")))
                }
            }
        } catch (e: Throwable) { /* older engine / not running: use prefs below */ }
        if (names.isEmpty()) {
            names.addAll(Prefs.SERVICE_IDS
                .filter { Prefs.serviceEnabled(this, it) }
                .map { serviceLabel(it) })
        }
        return if (names.isEmpty()) "No services active"
        else "Active: " + names.joinToString(", ")
    }

    private fun serviceLabel(id: String): String = when (id) {
        "file_server" -> "File Server"
        "websites" -> "Websites"
        "media" -> "Media"
        "api" -> "REST API"
        "cloud" -> "Personal Cloud"
        "dashboard" -> "Dashboard"
        else -> id
    }

    /** Re-reads engine state and updates the persistent notification
     *  (service start/stop, network change, thermal change). Event-
     *  driven only; the chronometer renders ticking uptime without
     *  any polling loop. No-op if the engine is down, so it can
     *  never resurrect a stopped server. */
    private fun refreshNotification() {
        if (state == BackgroundPolicy.State.STARTING ||
            state == BackgroundPolicy.State.RESTARTING
        ) return
        val status = try {
            JSONObject(EngineBridge.nativeStatus())
        } catch (e: Throwable) { JSONObject() }
        val running = status.optBoolean("running", false)
        if (!running) {
            if (state == BackgroundPolicy.State.RUNNING) {
                setState(BackgroundPolicy.State.STOPPED)
            }
            return
        }
        setState(BackgroundPolicy.State.RUNNING)
        notifyNow(runningNotification(status))
    }

    private fun buildNotification(
        text: String,
        detail: String? = null,
        title: String = "NODEVA server"
    ): Notification {
        val thermal = ThermalMonitor.level
        val fullDetail = when {
            thermal >= 3 -> "Thermal ${ThermalMonitor.label(thermal)}: concurrent work " +
                "reduced, sync deferred, thumbnails paused. Server keeps running." +
                (if (detail.isNullOrEmpty()) "" else "\n$detail")
            else -> detail
        }
        val openIntent = PendingIntent.getActivity(
            this, 0,
            Intent(this, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP),
            Compat.pendingIntentFlags()
        )
        val restartIntent = PendingIntent.getService(
            this, 2,
            Intent(this, ServerService::class.java).setAction(ACTION_RESTART),
            Compat.pendingIntentFlags()
        )
        val stopIntent = PendingIntent.getService(
            this, 1,
            Intent(this, ServerService::class.java).setAction(ACTION_STOP),
            Compat.pendingIntentFlags()
        )
        return Compat.notificationBuilder(
            this, CHANNEL_ID, NotificationManager.IMPORTANCE_LOW
        )
            .setSmallIcon(R.drawable.ic_stat_nodeva)
            .setContentTitle(title)
            .setContentText(if (fullDetail.isNullOrEmpty()) text else "$text · $fullDetail")
            .apply {
                if (!fullDetail.isNullOrEmpty()) {
                    setStyle(Notification.BigTextStyle().bigText("$text\n$fullDetail"))
                }
                // Live elapsed uptime in the notification header,
                // rendered by the system — zero wakeups, zero polling.
                if (startedAtWallMs > 0 && engineRunning) {
                    setWhen(startedAtWallMs)
                    setUsesChronometer(true)
                    setShowWhen(true)
                } else {
                    setShowWhen(false)
                }
            }
            .setContentIntent(openIntent)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .addAction(Notification.Action.Builder(null, "Restart", restartIntent).build())
            .addAction(Notification.Action.Builder(null, "Stop server", stopIntent).build())
            .build()
    }

    companion object {
        const val ACTION_START = "com.nodeva.app.START"
        const val ACTION_STOP = "com.nodeva.app.STOP"
        const val ACTION_RESTART = "com.nodeva.app.RESTART"
        const val ACTION_REFRESH = "com.nodeva.app.REFRESH"
        const val ACTION_RECOVER = "com.nodeva.app.RECOVER"
        private const val CHANNEL_ID = "nodeva_server"
        private const val NOTIF_ID = 1001
        private const val WAKE_LOCK_MAX_MS = 24L * 60 * 60 * 1000

        /** Lifecycle state, same process as the activity (no IPC).
         *  engineRunning is kept for existing callers. */
        @Volatile var state: BackgroundPolicy.State = BackgroundPolicy.State.STOPPED
        @Volatile var engineRunning: Boolean = false

        /**
         * Start the FGS. Throws on background-start refusal so the
         * boot receiver can fall back to tap-to-start; UI callers
         * use [startFromUi] which swallows into a status message.
         */
        fun start(ctx: Context, recovery: Boolean = false) {
            val action = if (recovery) ACTION_RECOVER else ACTION_START
            val intent = Intent(ctx, ServerService::class.java).setAction(action)
            if (Build.VERSION.SDK_INT >= 26) ctx.startForegroundService(intent)
            else ctx.startService(intent)
        }

        fun startFromUi(ctx: Context): String? = try {
            start(ctx)
            null
        } catch (e: Exception) {
            "Android refused the background start: ${e.message ?: e.javaClass.simpleName}"
        }

        fun restart(ctx: Context): String? = try {
            val intent = Intent(ctx, ServerService::class.java).setAction(ACTION_RESTART)
            if (Build.VERSION.SDK_INT >= 26) ctx.startForegroundService(intent)
            else ctx.startService(intent)
            null
        } catch (e: Exception) {
            "Android refused the restart: ${e.message ?: e.javaClass.simpleName}"
        }

        /** Ask the running foreground service to refresh its
         *  notification (active services / current IP). Safe to call
         *  when stopped: never creates the service just to refresh. */
        fun refresh(ctx: Context) {
            if (!engineRunning) return
            try {
                ctx.startService(
                    Intent(ctx, ServerService::class.java).setAction(ACTION_REFRESH)
                )
            } catch (e: Exception) { /* background start limits: ignore */ }
        }

        fun stop(ctx: Context) {
            Prefs.setDesiredRunning(ctx, false)
            try {
                ctx.startService(Intent(ctx, ServerService::class.java).setAction(ACTION_STOP))
            } catch (e: Exception) {
                // Service unreachable (already dead): stop the engine
                // directly so the UI stop control always works.
                try { EngineBridge.nativeStop() } catch (t: Throwable) { /* down */ }
                engineRunning = false
                state = BackgroundPolicy.State.STOPPED
            }
        }

        fun lanIp(): String? {
            try {
                val interfaces = NetworkInterface.getNetworkInterfaces()
                while (interfaces.hasMoreElements()) {
                    val iface = interfaces.nextElement()
                    if (!iface.isUp || iface.isLoopback) continue
                    val addrs = iface.inetAddresses
                    while (addrs.hasMoreElements()) {
                        val addr = addrs.nextElement()
                        if (!addr.isLoopbackAddress && addr.hostAddress?.contains(':') == false) {
                            return addr.hostAddress
                        }
                    }
                }
            } catch (e: Exception) { /* no network */ }
            return null
        }

        fun accessUrl(ctx: Context): String {
            val port = Prefs.port(ctx)
            return if (Prefs.lanEnabled(ctx)) {
                "http://${lanIp() ?: "127.0.0.1"}:$port/"
            } else {
                "http://127.0.0.1:$port/"
            }
        }
    }
}
