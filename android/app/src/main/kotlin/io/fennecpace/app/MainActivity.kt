package io.fennecpace.app

import android.Manifest
import android.app.NativeActivity
import android.content.ClipData
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import androidx.core.content.FileProvider
import java.io.File

/**
 * The app's only activity. The UI and everything else run in the native library
 * (`crates/app-android`); this class adds what needs the Android framework:
 *
 * - asks for the Bluetooth permissions and reports the answer to the library,
 * - keeps [RunService] running while the library says a run is open,
 * - opens the system share sheet for a report the library wrote into the app's storage,
 * - turns Back into "move to the background", so Back never ends the app (and with it the link
 *   to the treadmill) during a run.
 */
class MainActivity : NativeActivity() {

    private var backCallback: OnBackInvokedCallback? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        // Binds the `external` function below to the library that NativeActivity loads anyway.
        System.loadLibrary(LIBRARY)
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= 33) {
            // Above the default priority: on Android 14+ the Slint backend registers its own
            // callback, which finishes the activity when the UI does not use the Back key.
            val callback = OnBackInvokedCallback { moveTaskToBack(true) }
            onBackInvokedDispatcher.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_OVERLAY,
                callback,
            )
            backCallback = callback
        }
        reportPermission()
        if (!hasBluetoothPermission()) {
            requestPermissions(requestedPermissions(), REQUEST_PERMISSIONS)
        }
    }

    override fun onResume() {
        super.onResume()
        // The user may have changed the permission in the system settings meanwhile.
        reportPermission()
    }

    @Deprecated("Android 12 and older only; newer versions use the OnBackInvokedCallback")
    override fun onBackPressed() {
        moveTaskToBack(true)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQUEST_PERMISSIONS) {
            reportPermission()
        }
    }

    override fun onDestroy() {
        if (Build.VERSION.SDK_INT >= 33) {
            backCallback?.let { onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it) }
        }
        RunService.stop(this)
        super.onDestroy()
    }

    /**
     * Called by the native library (on its own thread) when a run opens or closes. Without the
     * Bluetooth permission there is no treadmill link to keep, and Android 14+ refuses this
     * service type, so it is not started then.
     */
    @Suppress("unused")
    fun setRunActive(active: Boolean) {
        runOnUiThread {
            if (active && hasBluetoothPermission()) {
                RunService.start(this)
            } else if (!active) {
                RunService.stop(this)
            }
        }
    }

    /**
     * Called by the native library (on its own thread) with a file it wrote below
     * `files/reports/`, the file's MIME type and its kind (`check`: a report of the check,
     * `debug`: the debug info zip, `run`: a run as FIT or TCX, `data`: the user's data file;
     * the keys of `FileKind` in `crates/app/src/export.rs`): opens the system share sheet for
     * it. The kind only picks the sheet's title; the folder was chosen by the native library.
     * The receiving app gets read access to this one file through the app's FileProvider;
     * nothing else of the app's storage is reachable. Throws if the file is not inside the
     * shared folder.
     */
    @Suppress("unused")
    fun shareFile(path: String, mime: String, kind: String) {
        val file = File(path)
        val uri = FileProvider.getUriForFile(this, "$packageName$REPORTS_AUTHORITY", file)
        val send = Intent(Intent.ACTION_SEND).apply {
            type = mime
            putExtra(Intent.EXTRA_STREAM, uri)
            putExtra(Intent.EXTRA_SUBJECT, file.name)
            // Lets the share sheet show the file and carries the read grant on every version.
            clipData = ClipData.newRawUri(file.name, uri)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        runOnUiThread {
            val title = when (kind) {
                "check" -> R.string.share_report
                "debug" -> R.string.share_debug
                "run" -> R.string.share_run
                "data" -> R.string.share_data
                else -> R.string.share_file
            }
            startActivity(Intent.createChooser(send, getString(title)))
        }
    }

    private fun reportPermission() {
        nativeBluetoothPermission(hasBluetoothPermission())
    }

    private fun hasBluetoothPermission(): Boolean =
        bluetoothPermissions().all {
            checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED
        }

    private external fun nativeBluetoothPermission(granted: Boolean)

    private companion object {
        const val LIBRARY = "fennecpace_android"
        const val REQUEST_PERMISSIONS = 1

        /** Suffix of the FileProvider authority in the manifest (after the application id). */
        const val REPORTS_AUTHORITY = ".reports"

        /** What scanning and connecting need on this Android version. */
        fun bluetoothPermissions(): Array<String> =
            if (Build.VERSION.SDK_INT >= 31) {
                arrayOf(Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_CONNECT)
            } else {
                arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
            }

        /** Asked once at start: Bluetooth, and on Android 13+ the run notification. */
        fun requestedPermissions(): Array<String> =
            if (Build.VERSION.SDK_INT >= 33) {
                bluetoothPermissions() + Manifest.permission.POST_NOTIFICATIONS
            } else {
                bluetoothPermissions()
            }
    }
}
