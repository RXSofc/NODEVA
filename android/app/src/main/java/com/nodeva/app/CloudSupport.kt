package com.nodeva.app

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import org.json.JSONObject

/**
 * Phase 4 Personal Cloud wiring that is not UI:
 *
 * 1. [NetworkState] — maps ConnectivityManager to the engine contract
 *    `cloud.network_state` (`wifi|unmetered|metered|offline|unknown`,
 *    docs/SYNC-PROTOCOL.md §7). Supplied in the start config and pushed
 *    live via JNI on every network change, so the in-engine scheduler
 *    honours wifi_only/unmetered pairs without an engine restart.
 *
 * 2. [CloudScheduler] — scheduled-sync policy while the foreground
 *    service lives. The engine already ticks every 60 s and starts due
 *    pairs (schedule intervals are >= 30 min, deletions are never
 *    auto-confirmed); this object is the Android-side contract around
 *    that tick, plus the documented WorkManager stub below.
 */
object NetworkState {
    /**
     * wifi      — active network is Wi-Fi (satisfies wifi_only)
     * unmetered — not Wi-Fi but Android reports it unmetered
     *             (e.g. ethernet / unmetered tether)
     * metered   — connected, metered (mobile data)
     * offline   — no active network
     * unknown   — capabilities unavailable; never satisfies
     *             wifi_only/unmetered in the engine (fail-closed)
     */
    fun current(ctx: Context): String {
        return try {
            val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE)
                as ConnectivityManager
            val network = cm.activeNetwork ?: return "offline"
            val caps = cm.getNetworkCapabilities(network) ?: return "unknown"
            when {
                caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
                caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) ->
                    "unmetered"
                else -> "metered"
            }
        } catch (e: Exception) {
            "unknown"
        }
    }

    /** Push the current state into the running engine (no-op reply
     *  when stopped; the next start config carries the fresh value). */
    fun pushToEngine(ctx: Context): String = try {
        val state = current(ctx)
        JSONObject(EngineBridge.nativeSetNetworkState(state))
            .optString("network_state", state)
    } catch (e: Throwable) {
        current(ctx)
    }
}

/**
 * Scheduled sync, honestly scoped:
 *
 * - While [ServerService] (foreground service) lives, the Rust engine
 *   ticks every 60 s and starts due pairs. That IS the in-app
 *   scheduler: no extra Android polling loop, no wake lock of its own,
 *   minimum interval 30 min (pair `schedule`), only while the server
 *   runs, network requirement checked against [NetworkState], and
 *   scheduled runs never confirm deletions.
 * - When the process is dead, nothing wakes it in this build.
 *   AndroidX WorkManager is not in the manual toolchain
 *   (cargo -> kotlinc -> aapt2 -> d8, no Gradle/AndroidX), so a real
 *   PeriodicWorkRequest cannot be compiled here. [WorkManagerStub]
 *   documents the exact interface a future Gradle build must fill;
 *   it is NOT wired to anything and must not be described as working.
 */
object CloudScheduler {
    /** Minimum scheduled interval the UI offers (engine contract). */
    const val MIN_INTERVAL_MINUTES = 30

    fun describe(ctx: Context): String =
        "In-app scheduler: engine checks due pairs every 60 s while " +
            "the server runs (minimum interval ${MIN_INTERVAL_MINUTES}m, " +
            "network now: ${NetworkState.current(ctx)}). Scheduled runs " +
            "never delete files. If the server is stopped, scheduled " +
            "sync does not run — WorkManager wake-up is not in this " +
            "build (no AndroidX in the manual toolchain)."
}

/**
 * DOCUMENTED STUB — not implemented, not called.
 *
 * A future Gradle/AndroidX build should implement this with:
 *   PeriodicWorkRequestBuilder<CloudSyncWorker>(30, MINUTES)
 *     .setConstraints(Constraints.Builder()
 *        .setRequiredNetworkType(NetworkType.UNMETERED) // per pair
 *        .setRequiresBatteryNotLow(true)
 *        .build())
 * where CloudSyncWorker starts ServerService if needed, waits for the
 * engine, then calls EngineBridge.nativeCloud("start", ...) with
 * confirm_deletions=false, and stops the service again only if it
 * started it. Until then, scheduled sync requires the server running.
 */
interface WorkManagerStub {
    fun enqueuePeriodicSync(pairId: String, intervalMinutes: Long, unmeteredOnly: Boolean)
    fun cancelPeriodicSync(pairId: String)
}
