package com.nodeva.app

import android.app.ActivityManager
import android.content.Context
import android.os.Build
import android.os.Debug
import android.os.PowerManager
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL

/**
 * Phase 5 performance support: thermal awareness, diagnostics fetch,
 * and measured app-memory readings. No AndroidX, no new permissions
 * (thermal status needs none), minSdk 23 with API 29 guards.
 *
 * Thermal policy (also shown in the UI): at severe (3) or above the
 * engine is told to reduce concurrent work, defer sync, and pause
 * thumbnail generation. NODEVA never shuts the server down by itself
 * because of temperature; Android's own emergency/shutdown levels
 * remain the system's decision.
 */
object ThermalMonitor {

    /** -1 = unknown / not measurable on this Android version. */
    @Volatile var level: Int = -1
        private set

    val supported: Boolean get() = Build.VERSION.SDK_INT >= 29

    private var refCount = 0
    private var listenerHandle: Any? = null
    private var appContext: Context? = null
    private val uiListeners = mutableSetOf<(Int) -> Unit>()

    fun label(l: Int): String = when (l) {
        0 -> "none"
        1 -> "light"
        2 -> "moderate"
        3 -> "severe"
        4 -> "critical"
        5 -> "emergency"
        6 -> "shutdown"
        else -> "n/a (not measurable)"
    }

    /** Register (refcounted) while the activity or the foreground
     *  service is alive. Balanced by [release]. On API < 29 this is a
     *  no-op and [level] stays -1 so the UI can show n/a honestly. */
    @Synchronized
    fun acquire(ctx: Context) {
        refCount++
        if (refCount > 1 || !supported) return
        val app = ctx.applicationContext
        appContext = app
        try {
            listenerHandle = ThermalApi29.register(app) { status -> onLevel(status) }
            onLevel(ThermalApi29.current(app))
        } catch (e: Exception) {
            listenerHandle = null
            level = -1
        }
    }

    @Synchronized
    fun release() {
        if (refCount > 0) refCount--
        if (refCount > 0) return
        val app = appContext
        val handle = listenerHandle
        listenerHandle = null
        appContext = null
        if (app != null && handle != null && supported) {
            try { ThermalApi29.unregister(app, handle) } catch (e: Exception) { /* gone */ }
        }
    }

    @Synchronized
    fun addUiListener(l: (Int) -> Unit) { uiListeners.add(l) }

    @Synchronized
    fun removeUiListener(l: (Int) -> Unit) { uiListeners.remove(l) }

    private fun onLevel(status: Int) {
        val changed = status != level
        level = status
        pushToEngine()
        if (!changed) return
        val targets = synchronized(this) { uiListeners.toList() }
        for (t in targets) try { t(status) } catch (e: Exception) { /* UI gone */ }
    }

    /** Push the current level into the engine. Only while the server
     *  is running, and an older .so without the symbol must never
     *  crash the app. */
    fun pushToEngine() {
        if (level < 0 || !ServerService.engineRunning) return
        // Off the caller's thread: acquire() and the thermal callback
        // both run on the main thread, JNI must not block it. Reading
        // [level] inside the thread means rapid changes coalesce to
        // the latest value instead of arriving out of order.
        Thread {
            val l = level
            if (l < 0 || !ServerService.engineRunning) return@Thread
            try {
                EngineBridge.nativeSetThermalLevel(l)
            } catch (e: UnsatisfiedLinkError) {
            // Engine build predates Phase 5 thermal JNI; UI still
            // shows the measured level and the policy text.
            } catch (e: Throwable) {
                // Engine stopping concurrently; next start re-pushes.
            }
        }.start()
    }
}

/** API 29+ thermal calls isolated so API 23-28 never resolves these
 *  symbols. Only touched when ThermalMonitor.supported is true. */
private object ThermalApi29 {
    fun current(ctx: Context): Int =
        (ctx.getSystemService(Context.POWER_SERVICE) as PowerManager).currentThermalStatus

    fun register(ctx: Context, onChange: (Int) -> Unit): Any {
        val pm = ctx.getSystemService(Context.POWER_SERVICE) as PowerManager
        val listener = PowerManager.OnThermalStatusChangedListener { status ->
            onChange(status)
        }
        pm.addThermalStatusListener(ctx.mainExecutor, listener)
        return listener
    }

    fun unregister(ctx: Context, handle: Any) {
        val pm = ctx.getSystemService(Context.POWER_SERVICE) as PowerManager
        pm.removeThermalStatusListener(
            handle as PowerManager.OnThermalStatusChangedListener
        )
    }
}

/** Result of one diagnostics read. [json] is null when the engine did
 *  not provide diagnostics; [error] then says why, for honest UI. */
data class DiagResult(val json: JSONObject?, val source: String, val error: String?)

/**
 * Diagnostics source order (Phase 5 contract):
 * 1. a "diagnostics" object embedded in the already-fetched
 *    nativeStatus payload (no extra JNI crossing), or diagnostics
 *    fields at the top level of that payload;
 * 2. GET http://127.0.0.1:<port>/api/v1/diagnostics on loopback.
 * The endpoint requires auth; the app holds only the password hash,
 * so if the engine does not allow owner-loopback reads this returns
 * an error and the UI shows n/a instead of invented numbers.
 * Call from a background thread only.
 */
object DiagnosticsClient {

    fun fetch(ctx: Context, status: JSONObject?): DiagResult {
        status?.optJSONObject("diagnostics")?.let {
            return DiagResult(it, "engine status (JNI)", null)
        }
        if (status != null && (status.has("thread_count") || status.has("rss_bytes") ||
                status.has("engine_state"))
        ) {
            return DiagResult(status, "engine status (JNI)", null)
        }
        if (status?.optBoolean("running") != true) {
            return DiagResult(null, "none", "server is stopped")
        }
        val port = status.optInt("port", Prefs.port(ctx))
        var conn: HttpURLConnection? = null
        return try {
            conn = (URL("http://127.0.0.1:$port/api/v1/diagnostics")
                .openConnection() as HttpURLConnection).apply {
                connectTimeout = 1500
                readTimeout = 1500
                requestMethod = "GET"
            }
            val code = conn.responseCode
            if (code != 200) {
                DiagResult(null, "GET /api/v1/diagnostics",
                    "HTTP $code (auth required or endpoint unavailable)")
            } else {
                val body = conn.inputStream.bufferedReader().use { it.readText() }
                DiagResult(JSONObject(body), "GET /api/v1/diagnostics", null)
            }
        } catch (e: Exception) {
            DiagResult(null, "GET /api/v1/diagnostics",
                e.message ?: "request failed")
        } finally {
            conn?.disconnect()
        }
    }
}

/** Measured app memory (Android-reported, not estimated) plus the
 *  JVM heap figures, which are only an estimate of live objects. */
data class MemorySnapshot(
    val pssTotalKb: Int,
    val pssDalvikKb: Int,
    val pssNativeKb: Int,
    val pssOtherKb: Int,
    val deviceAvailBytes: Long,
    val deviceTotalBytes: Long,
    val deviceLowMemory: Boolean,
    val heapUsedBytesEstimate: Long,
    val heapMaxBytes: Long
)

object MemoryProbe {
    fun snapshot(ctx: Context): MemorySnapshot {
        val dbg = Debug.MemoryInfo()
        Debug.getMemoryInfo(dbg)
        val am = ctx.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        val mi = ActivityManager.MemoryInfo()
        am.getMemoryInfo(mi)
        val rt = Runtime.getRuntime()
        return MemorySnapshot(
            pssTotalKb = dbg.totalPss,
            pssDalvikKb = dbg.dalvikPss,
            pssNativeKb = dbg.nativePss,
            pssOtherKb = dbg.otherPss,
            deviceAvailBytes = mi.availMem,
            deviceTotalBytes = mi.totalMem,
            deviceLowMemory = mi.lowMemory,
            heapUsedBytesEstimate = rt.totalMemory() - rt.freeMemory(),
            heapMaxBytes = rt.maxMemory()
        )
    }
}
