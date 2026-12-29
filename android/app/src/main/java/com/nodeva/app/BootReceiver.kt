package com.nodeva.app

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Opt-in auto-start after reboot / app update.
 *
 * Platform reality, handled rather than promised away:
 * - Android 12+ restricts foreground-service starts from the
 *   background; BOOT_COMPLETED is an exemption on many versions,
 *   but Android 15 additionally bars dataSync-type FGS starts from
 *   BOOT_COMPLETED receivers for apps targeting it, and OEM battery
 *   managers may defer or drop the broadcast entirely.
 * - So: try the lawful start; on refusal, post a tap-to-start
 *   notification. Tapping opens the app (user-initiated), which may
 *   then start the FGS. No retry loop, no crash.
 * - Not directBootAware: NODEVA config + Keystore live in
 *   credential-encrypted storage, unavailable before first unlock.
 *   Auto-start therefore happens after the user unlocks the phone.
 */
class BootReceiver : BroadcastReceiver() {

    override fun onReceive(context: Context, intent: Intent?) {
        val action = intent?.action ?: return
        if (action != Intent.ACTION_BOOT_COMPLETED &&
            action != Intent.ACTION_MY_PACKAGE_REPLACED
        ) return
        val auto = Prefs.autoStartAfterBoot(context)
        val setup = Prefs.isSetupDone(context)
        // Pre-checks first so a disabled toggle never touches FGS APIs.
        when (BackgroundPolicy.bootDecision(auto, setup, fgsStartAllowed = true)) {
            BackgroundPolicy.BootDecision.SKIP_DISABLED,
            BackgroundPolicy.BootDecision.SKIP_SETUP_INCOMPLETE -> return
            else -> Unit
        }
        val started = try {
            ServerService.start(context, recovery = true)
            true
        } catch (e: Exception) {
            // ForegroundServiceStartNotAllowedException (API 31+) and
            // OEM variants land here. Graceful fallback below.
            false
        }
        if (!started) {
            when (BackgroundPolicy.bootDecision(auto, setup, fgsStartAllowed = false)) {
                BackgroundPolicy.BootDecision.TAP_TO_START_FALLBACK ->
                    postTapToStart(context)
                else -> Unit
            }
        }
    }

    private fun postTapToStart(context: Context) {
        // No-op below API 26 (channels do not exist there).
        Compat.ensureChannel(
            context, ALERT_CHANNEL_ID, "NODEVA alerts",
            NotificationManager.IMPORTANCE_DEFAULT,
            "Server needs a tap to start after reboot"
        )
        val open = PendingIntent.getActivity(
            context, 10,
            Intent(context, MainActivity::class.java)
                .putExtra(MainActivity.EXTRA_START_ON_OPEN, true)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP),
            Compat.pendingIntentFlags()
        )
        val notification = Compat.notificationBuilder(
            context, ALERT_CHANNEL_ID, NotificationManager.IMPORTANCE_DEFAULT
        )
            .setSmallIcon(R.drawable.ic_stat_nodeva)
            .setContentTitle("NODEVA auto-start blocked by Android")
            .setContentText("Tap to start the server. Background-start rules " +
                "or battery optimization prevented an automatic start.")
            .setStyle(Notification.BigTextStyle().bigText(
                "Tap to start the server. Android background-start rules " +
                    "or the manufacturer's battery manager prevented an " +
                    "automatic start after reboot."))
            .setContentIntent(open)
            .setAutoCancel(true)
            .build()
        Compat.notify(context, ALERT_NOTIF_ID, notification)
    }

    companion object {
        const val ALERT_CHANNEL_ID = "nodeva_alerts"
        const val ALERT_NOTIF_ID = 1002
    }
}
