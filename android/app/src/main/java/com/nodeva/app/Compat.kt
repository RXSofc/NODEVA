package com.nodeva.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.os.Build

/**
 * API-level compatibility shims (Phase 6 minSdk audit).
 *
 * minSdk is 23 (Android 6.0). That floor is set by security, not by
 * convenience: the admin password hash is encrypted with an Android
 * Keystore AES-GCM key (KeyGenParameterSpec / KeyProperties, API 23).
 * Below 23 there is no symmetric Keystore key, and weakening secret
 * storage to reach Android 5.x was rejected.
 *
 * Everything newer than 23 that NODEVA uses is guarded here or at
 * the call site, with an honest fallback instead of a crash:
 * - Notification channels + Notification.Builder(ctx, channelId):
 *   API 26. Below that, plain Builder(ctx) + priority.
 * - startForegroundService: API 26 (call sites fall back to
 *   startService; the service still calls startForeground itself).
 * - Foreground-service type argument: API 29 (call site guard).
 * - stopForeground(int): API 24; below that stopForeground(true).
 * - PendingIntent.FLAG_IMMUTABLE: API 23 — exactly the floor, but
 *   routed through here so the audit lives in one place.
 * - DocumentsContract.move/copyDocument: API 24 (SafBridge returns
 *   "unsupported" on API 23 instead of crashing).
 * - Thermal status: API 29 (ThermalMonitor, shows n/a below).
 * - POST_NOTIFICATIONS runtime permission: API 33 (call site guard;
 *   below that notifications are install-time).
 * - registerDefaultNetworkCallback: API 24 (MainActivity falls back
 *   to registerNetworkCallback with an empty request on API 23).
 * - Adaptive launcher icon: API 26 (mipmap-anydpi-v26); a layer-list
 *   fallback lives in mipmap-anydpi for API 23-25.
 */
object Compat {

    fun pendingIntentFlags(): Int =
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE

    /** Create the channel on API 26+; no-op below (channels do not
     *  exist there and notifications work without one). */
    fun ensureChannel(
        ctx: Context, id: String, name: String, importance: Int,
        description: String
    ) {
        if (Build.VERSION.SDK_INT < 26) return
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE)
            as NotificationManager
        if (nm.getNotificationChannel(id) == null) {
            nm.createNotificationChannel(
                NotificationChannel(id, name, importance).apply {
                    this.description = description
                    setShowBadge(false)
                }
            )
        }
    }

    /** Notification.Builder with a channel on API 26+, legacy
     *  builder + priority below. [importance] is a
     *  NotificationManager.IMPORTANCE_* value, mapped to the legacy
     *  Notification.PRIORITY_* scale on API 23-25. */
    @Suppress("DEPRECATION")
    fun notificationBuilder(
        ctx: Context, channelId: String, importance: Int
    ): Notification.Builder {
        return if (Build.VERSION.SDK_INT >= 26) {
            Notification.Builder(ctx, channelId)
        } else {
            Notification.Builder(ctx).setPriority(
                when (importance) {
                    NotificationManager.IMPORTANCE_HIGH,
                    NotificationManager.IMPORTANCE_MAX -> Notification.PRIORITY_HIGH
                    NotificationManager.IMPORTANCE_LOW,
                    NotificationManager.IMPORTANCE_MIN -> Notification.PRIORITY_LOW
                    else -> Notification.PRIORITY_DEFAULT
                }
            )
        }
    }

    fun notify(ctx: Context, id: Int, notification: Notification) {
        try {
            (ctx.getSystemService(Context.NOTIFICATION_SERVICE)
                as NotificationManager).notify(id, notification)
        } catch (e: Exception) { /* notifications denied; FGS still runs */ }
    }

    /** stopForeground(STOP_FOREGROUND_REMOVE) is API 24+; the boolean
     *  form is the pre-24 equivalent (remove the notification). */
    @Suppress("DEPRECATION")
    fun stopForegroundRemove(service: Service) {
        if (Build.VERSION.SDK_INT >= 24) {
            service.stopForeground(Service.STOP_FOREGROUND_REMOVE)
        } else {
            service.stopForeground(true)
        }
    }
}
