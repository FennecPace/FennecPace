package io.fennecpace.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log

/**
 * A foreground service of type `connectedDevice` that runs for the duration of a run, with a
 * partial wake lock, so that Android keeps the app and its Bluetooth link alive while the
 * screen is off. The link itself lives in the native library. Its notification has Pause and Stop
 * ([RunButtons]), on the lock screen too.
 *
 * It also keeps the process alive when the app is swiped out of the list of recent apps, until
 * the native library has stopped the belt (see `MainActivity.onDestroy`).
 */
class RunService : Service() {

    private var wakeLock: PowerManager.WakeLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(
                    NOTIFICATION_ID,
                    notification(this),
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
                )
            } else {
                startForeground(NOTIFICATION_ID, notification(this))
            }
        } catch (e: RuntimeException) {
            // For example a missing Bluetooth permission on Android 14+. The run goes on; only
            // the screen-off protection is missing.
            Log.e(TAG, "could not start the run service", e)
            stopSelf()
            return START_NOT_STICKY
        }
        if (wakeLock == null) {
            val power = getSystemService(Context.POWER_SERVICE) as PowerManager
            // No timeout: released when the run ends (onDestroy).
            wakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "FennecPace:run").apply {
                setReferenceCounted(false)
                acquire()
            }
        }
        running = true
        // Not restarted by the system after a kill: the run is gone with the process.
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        running = false
        wakeLock?.release()
        wakeLock = null
        super.onDestroy()
    }

    companion object {
        private const val TAG = "FennecPace"
        private const val CHANNEL_ID = "run"
        private const val NOTIFICATION_ID = 1

        /** The service runs and its notification is up. Main thread only. */
        private var running = false

        /** What the notification says and offers: a `RunState`. Main thread only. */
        private var state = RunState.NONE

        /** Starts the service, or brings the notification of the running one up to date. */
        fun show(context: Context, state: Int) {
            this.state = state
            if (running) {
                // Not startForegroundService: that is refused while the app is in the background.
                context.getSystemService(NotificationManager::class.java)
                    .notify(NOTIFICATION_ID, notification(context))
                return
            }
            try {
                context.startForegroundService(Intent(context, RunService::class.java))
            } catch (e: IllegalStateException) {
                // Android 12+ refuses it while the app is in the background. The run goes on.
                Log.e(TAG, "could not start the run service", e)
            }
        }

        fun stop(context: Context) {
            state = RunState.NONE
            context.stopService(Intent(context, RunService::class.java))
        }

        private fun notification(context: Context): Notification {
            val manager = context.getSystemService(NotificationManager::class.java)
            val channel = NotificationChannel(
                CHANNEL_ID,
                context.getString(R.string.run_channel),
                NotificationManager.IMPORTANCE_LOW,
            )
            channel.description = context.getString(R.string.run_channel_description)
            manager.createNotificationChannel(channel)
            val open = PendingIntent.getActivity(
                context,
                0,
                Intent(context, MainActivity::class.java)
                    .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE,
            )
            val (title, text) = when (state) {
                RunState.PAUSED -> R.string.run_paused_title to R.string.run_paused_text
                RunState.STOPPING -> R.string.run_stopping_title to R.string.run_stopping_text
                RunState.CLOSING -> R.string.run_stopping_title to R.string.run_closing_text
                else -> R.string.run_notification_title to R.string.run_notification_text
            }
            val builder = Notification.Builder(context, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_run)
                .setContentTitle(context.getString(title))
                .setContentText(context.getString(text))
                .setContentIntent(open)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                // Nothing private in it, and Stop has to be in reach on the lock screen.
                .setVisibility(Notification.VISIBILITY_PUBLIC)
            if (Build.VERSION.SDK_INT >= 31) {
                // At once, not after the 10 seconds Android otherwise waits.
                builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
            }
            for (button in RunButtons.offered(state)) {
                builder.addAction(
                    Notification.Action.Builder(
                        Icon.createWithResource(context, button.icon),
                        context.getString(button.label),
                        button.intent(context),
                    ).build(),
                )
            }
            return builder.build()
        }
    }
}
