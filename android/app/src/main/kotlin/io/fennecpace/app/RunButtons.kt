package io.fennecpace.app

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** The state of the run, as the native library reports it (`run_state` in `android.rs`). */
object RunState {
    /** No run. */
    const val NONE = 0

    /** The summary of a finished run is open: nothing to stop. */
    const val SUMMARY = 1
    const val RUNNING = 2
    const val PAUSED = 3
    const val STOPPING = 4

    /** A run is open and the belt has not been started on the console yet. */
    const val WAITING = 5

    /**
     * The app was closed during a run and the native library is stopping the belt. Set by
     * `MainActivity.onDestroy`, never reported by the library. Nothing outside can be pressed.
     */
    const val CLOSING = 6

    /** A run is open: the belt moves or may start to. */
    fun onBelt(state: Int): Boolean = state >= RUNNING
}

/**
 * Pause and Stop outside the app, for the run notification and the small picture-in-picture
 * window. There is no Resume: it would set the belt moving, so it stays in the app.
 */
enum class RunButtons(val action: String, val icon: Int, val label: Int) {
    PAUSE("io.fennecpace.app.PAUSE", R.drawable.ic_run_pause, R.string.run_pause),
    STOP("io.fennecpace.app.STOP", R.drawable.ic_run_stop, R.string.run_stop);

    fun intent(context: Context): PendingIntent = PendingIntent.getBroadcast(
        context,
        0,
        Intent(context, RunButtonReceiver::class.java)
            .setAction(action)
            .addFlags(Intent.FLAG_RECEIVER_FOREGROUND),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    companion object {
        /**
         * Stop as long as the belt may move, also while it is being stopped; nothing while the
         * app closes, when a press would reach nobody.
         */
        fun offered(state: Int): List<RunButtons> = when (state) {
            RunState.RUNNING -> listOf(PAUSE, STOP)
            RunState.PAUSED, RunState.STOPPING, RunState.WAITING -> listOf(STOP)
            else -> emptyList()
        }
    }
}

/** Hands a press of [RunButtons] to the native library. */
class RunButtonReceiver : BroadcastReceiver() {

    override fun onReceive(context: Context, intent: Intent) {
        // A press that outlived the app: the system starts the process for it, without the
        // native library and without a run.
        if (!libraryLoaded) {
            return
        }
        when (intent.action) {
            RunButtons.PAUSE.action -> nativePause()
            RunButtons.STOP.action -> nativeStop()
        }
    }

    private external fun nativePause()

    private external fun nativeStop()

    companion object {
        /** Set by [MainActivity] once the native library is there. */
        @Volatile
        var libraryLoaded = false
    }
}
