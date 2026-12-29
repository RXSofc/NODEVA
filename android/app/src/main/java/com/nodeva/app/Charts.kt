package com.nodeva.app

import android.animation.ValueAnimator
import android.app.ActivityManager
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.net.TrafficStats
import android.os.Debug
import android.os.StatFs
import android.os.SystemClock
import android.provider.Settings
import android.view.View
import java.io.File
import kotlin.math.max

/**
 * Live monitoring (rc.2): real device telemetry only, sampled while
 * Overview/Diagnostics is visible (integrated into the existing poll;
 * nothing samples in the background). Unreadable metrics stay null and
 * render as n/a — never interpolated, never fabricated.
 *
 * CPU scope, honestly labelled in the UI:
 *  1. system-wide from /proc/stat deltas when readable;
 *  2. fallback: this app's process CPU time delta
 *     (android.os.Process.getElapsedCpuTime) over wall time, as a
 *     percentage of total capacity (divided by core count).
 * RAM: ActivityManager.MemoryInfo avail/total + app PSS (Debug).
 * Network: TrafficStats total Rx/Tx byte deltas -> bytes/second.
 * Storage: StatFs on the sandbox volume.
 */

data class TelemetrySample(
    val cpuPct: Float?,
    val cpuScope: String,
    val ramUsedPct: Float?,
    val ramAvailBytes: Long,
    val ramTotalBytes: Long,
    val appPssKb: Int,
    val rxBytesPerSec: Float?,
    val txBytesPerSec: Float?,
    val storageUsedPct: Float?,
    val storageFreeBytes: Long,
    val storageTotalBytes: Long
)

object Telemetry {
    const val HISTORY = 60

    val cpuHistory = ArrayDeque<Float?>()
    val ramHistory = ArrayDeque<Float?>()
    val rxHistory = ArrayDeque<Float?>()
    val txHistory = ArrayDeque<Float?>()

    @Volatile var last: TelemetrySample? = null
        private set

    private var prevStatTotal = -1L
    private var prevStatIdle = -1L
    private var prevProcCpuMs = -1L
    private var prevWallMs = -1L
    private var prevRx = -1L
    private var prevTx = -1L
    private var prevNetWallMs = -1L

    private fun push(q: ArrayDeque<Float?>, v: Float?) {
        q.addLast(v)
        while (q.size > HISTORY) q.removeFirst()
    }

    /** One sample. Call from a background thread (file + binder reads). */
    @Synchronized
    fun sample(ctx: Context): TelemetrySample {
        val nowWall = SystemClock.elapsedRealtime()

        // --- CPU ---
        var cpu: Float? = null
        var scope = "n/a (not measurable)"
        val stat = readProcStat()
        if (stat != null) {
            val (total, idle) = stat
            if (prevStatTotal >= 0 && total > prevStatTotal) {
                val dTotal = (total - prevStatTotal).toDouble()
                val dIdle = (idle - prevStatIdle).toDouble()
                cpu = ((1.0 - dIdle / dTotal) * 100.0).toFloat().coerceIn(0f, 100f)
                scope = "device CPU, system-wide (/proc/stat)"
            } else {
                scope = "device CPU, system-wide (/proc/stat) — first sample"
            }
            prevStatTotal = total
            prevStatIdle = idle
            // Keep the fallback baseline fresh too, in case /proc/stat
            // becomes unreadable mid-session.
            prevProcCpuMs = android.os.Process.getElapsedCpuTime()
            prevWallMs = nowWall
        } else {
            val procCpu = android.os.Process.getElapsedCpuTime()
            if (prevProcCpuMs >= 0 && nowWall > prevWallMs) {
                val cores = max(1, Runtime.getRuntime().availableProcessors())
                val pct = (procCpu - prevProcCpuMs).toDouble() /
                    (nowWall - prevWallMs).toDouble() * 100.0 / cores
                cpu = pct.toFloat().coerceIn(0f, 100f)
                scope = "NODEVA process CPU only (/proc/stat unreadable; % of total capacity)"
            } else {
                scope = "NODEVA process CPU only (/proc/stat unreadable) — first sample"
            }
            prevProcCpuMs = procCpu
            prevWallMs = nowWall
        }

        // --- RAM ---
        var ramPct: Float? = null
        var avail = -1L
        var totalMem = -1L
        try {
            val am = ctx.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
            val mi = ActivityManager.MemoryInfo()
            am.getMemoryInfo(mi)
            avail = mi.availMem
            totalMem = mi.totalMem
            if (totalMem > 0) {
                ramPct = ((totalMem - avail).toDouble() / totalMem * 100.0)
                    .toFloat().coerceIn(0f, 100f)
            }
        } catch (e: Exception) { /* stays n/a */ }
        val pssKb = try {
            val dbg = Debug.MemoryInfo()
            Debug.getMemoryInfo(dbg)
            dbg.totalPss
        } catch (e: Exception) { -1 }

        // --- Network throughput ---
        var rxRate: Float? = null
        var txRate: Float? = null
        val rx = TrafficStats.getTotalRxBytes()
        val tx = TrafficStats.getTotalTxBytes()
        if (rx != TrafficStats.UNSUPPORTED.toLong() &&
            tx != TrafficStats.UNSUPPORTED.toLong() && rx >= 0 && tx >= 0
        ) {
            if (prevRx >= 0 && nowWall > prevNetWallMs && rx >= prevRx && tx >= prevTx) {
                val dt = (nowWall - prevNetWallMs) / 1000.0
                rxRate = ((rx - prevRx) / dt).toFloat()
                txRate = ((tx - prevTx) / dt).toFloat()
            }
            prevRx = rx
            prevTx = tx
            prevNetWallMs = nowWall
        }

        // --- Storage (sandbox volume) ---
        var storagePct: Float? = null
        var free = -1L
        var totalBytes = -1L
        try {
            val statFs = StatFs(Prefs.rootDir(ctx).absolutePath)
            free = statFs.availableBytes
            totalBytes = statFs.totalBytes
            if (totalBytes > 0) {
                storagePct = ((totalBytes - free).toDouble() / totalBytes * 100.0)
                    .toFloat().coerceIn(0f, 100f)
            }
        } catch (e: Exception) { /* stays n/a */ }

        val s = TelemetrySample(
            cpu, scope, ramPct, avail, totalMem, pssKb,
            rxRate, txRate, storagePct, free, totalBytes
        )
        push(cpuHistory, cpu)
        push(ramHistory, ramPct)
        push(rxHistory, rxRate)
        push(txHistory, txRate)
        last = s
        return s
    }

    /** First "cpu" line of /proc/stat: (total jiffies, idle+iowait). */
    private fun readProcStat(): Pair<Long, Long>? = try {
        val line = File("/proc/stat").bufferedReader().use { it.readLine() }
        if (line == null || !line.startsWith("cpu ")) null
        else {
            val parts = line.trim().split(Regex("\\s+")).drop(1)
                .mapNotNull { it.toLongOrNull() }
            if (parts.size < 5) null
            else {
                val idle = parts[3] + parts[4] // idle + iowait
                Pair(parts.sum(), idle)
            }
        }
    } catch (e: Exception) {
        null // SELinux/permission on many Android 10+ devices: fallback path
    }
}

