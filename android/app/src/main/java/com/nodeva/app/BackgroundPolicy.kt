package com.nodeva.app

/**
 * Pure always-on decisions, deliberately free of Android types so the
 * state machine can be unit-tested on the VM (android/tests).
 * ServerService owns the side effects; this file only decides.
 */
object BackgroundPolicy {

    enum class State { STOPPED, STARTING, RUNNING, STOPPING, RESTARTING, ERROR }
    enum class Action { START, STOP, RESTART, REFRESH, RECOVER }
    enum class Decision { START_ENGINE, STOP_ENGINE, RESTART_ENGINE, REFRESH_ONLY, NO_OP }

    /**
     * Duplicate-start guard: START/RECOVER while STARTING, RUNNING or
     * RESTARTING never spawns a second engine. RESTART from STOPPED is
     * a plain start; STOP from STOPPED is a no-op.
     */
    fun decide(action: Action, state: State): Decision = when (action) {
        Action.START, Action.RECOVER -> when (state) {
            State.STOPPED, State.ERROR -> Decision.START_ENGINE
            else -> Decision.NO_OP
        }
        Action.STOP -> when (state) {
            State.STOPPED -> Decision.NO_OP
            else -> Decision.STOP_ENGINE
        }
        Action.RESTART -> when (state) {
            State.STOPPED, State.ERROR -> Decision.START_ENGINE
            State.STOPPING -> Decision.NO_OP
            else -> Decision.RESTART_ENGINE
        }
        Action.REFRESH -> when (state) {
            State.RUNNING -> Decision.REFRESH_ONLY
            else -> Decision.NO_OP
        }
    }

    enum class BootDecision { START, SKIP_DISABLED, SKIP_SETUP_INCOMPLETE, TAP_TO_START_FALLBACK }

    /**
     * Boot / package-replaced decision. Auto-start is opt-in (default
     * off) and requires completed setup. [fgsStartAllowed] is false
     * when the platform refuses a foreground-service start from the
     * receiver (e.g. Android 15 dataSync restrictions): the caller
     * then posts a tap-to-start notification instead of crashing or
     * retry-looping.
     */
    fun bootDecision(
        autoStartEnabled: Boolean,
        setupDone: Boolean,
        fgsStartAllowed: Boolean
    ): BootDecision = when {
        !autoStartEnabled -> BootDecision.SKIP_DISABLED
        !setupDone -> BootDecision.SKIP_SETUP_INCOMPLETE
        !fgsStartAllowed -> BootDecision.TAP_TO_START_FALLBACK
        else -> BootDecision.START
    }

    /**
     * Sticky-restart / process-recreation decision: only resurrect
     * when the user had the server running (persisted desired state)
     * and setup is complete. A user-stopped server stays stopped.
     */
    fun shouldRecover(desiredRunning: Boolean, setupDone: Boolean): Boolean =
        desiredRunning && setupDone

    /** Bounded recovery backoff: max 3 retries, then give up loudly
     *  (error notification), never an aggressive restart loop. */
    val RETRY_DELAYS_MS = longArrayOf(5_000L, 15_000L, 45_000L)

    fun retryDelayMs(failedAttempts: Int): Long? =
        RETRY_DELAYS_MS.getOrNull(failedAttempts - 1)

    fun formatUptime(totalSecs: Long): String {
        val s = totalSecs.coerceAtLeast(0)
        val d = s / 86_400
        val h = (s % 86_400) / 3_600
        val m = (s % 3_600) / 60
        val sec = s % 60
        return when {
            d > 0 -> "${d}d ${h}h ${m}m"
            h > 0 -> "${h}h ${m}m"
            m > 0 -> "${m}m ${sec}s"
            else -> "${sec}s"
        }
    }

    data class NotificationText(val title: String, val line: String, val detail: String)

    /**
     * Persistent-notification content: status + access URL (LAN IP
     * when LAN is on, loopback otherwise), active services, uptime.
     * The live ticking elapsed time is rendered by the notification
     * chronometer, so this text only refreshes on state changes —
     * no per-second notify() spam, no polling loop.
     */
    fun notificationText(
        running: Boolean,
        accessUrl: String,
        activeServices: String,
        uptimeSecs: Long
    ): NotificationText =
        if (running) NotificationText(
            title = "NODEVA server running",
            line = accessUrl,
            detail = "$activeServices · Uptime ${formatUptime(uptimeSecs)}"
        ) else NotificationText(
            title = "NODEVA server",
            line = accessUrl,
            detail = activeServices
        )
}
