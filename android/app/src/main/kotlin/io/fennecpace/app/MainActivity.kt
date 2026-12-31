package io.fennecpace.app

import android.Manifest
import android.app.ActivityManager
import android.app.NativeActivity
import android.app.PictureInPictureParams
import android.app.RemoteAction
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ContentResolver
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.drawable.Icon
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.provider.Settings
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import android.util.Log
import android.util.Rational
import android.view.WindowManager
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import androidx.core.content.FileProvider
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.util.Locale
import java.util.concurrent.atomic.AtomicLong
import kotlin.concurrent.thread

/**
 * The app's only activity. The UI and everything else run in the native library
 * (`crates/app-android`); this class adds what needs the Android framework:
 *
 * - asks for the Bluetooth permissions and reports the answer to the library,
 * - keeps [RunService] running while the library says a run is open,
 * - shows the small picture-in-picture window when the user leaves the app during a run,
 * - opens the system share sheet for a report the library wrote into the app's storage,
 * - keeps the screen on while the library asks for it (a run is open),
 * - pins the app to the screen during a run, if the user switched that on,
 * - says the library's voice cues with the system's text to speech,
 * - opens the system document picker for "Import data" and hands a copy of the chosen file to
 *   the library,
 * - takes a workout file another app opens or shares with this one ("Open with", "Share") and
 *   hands a copy of it to the library the same way,
 * - starts and stops the foot pod ([FootPodServer], "Send speed to a watch") and asks for the
 *   advertise permission it needs,
 * - turns Back into "move to the background", so Back never ends the app (and with it the link
 *   to the treadmill) during a run,
 * - hands a checked update (APK) to the system installer and opens a release page in the
 *   browser,
 * - "Scan codes" (phone transfer): says whether there is a camera, asks for the camera
 *   permission when the user taps the button and opens [ScannerActivity], and passes the
 *   library's answers to it.
 */
class MainActivity : NativeActivity() {

    private var backCallback: OnBackInvokedCallback? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        // Binds the `external` function below to the library that NativeActivity loads anyway.
        System.loadLibrary(LIBRARY)
        RunButtonReceiver.libraryLoaded = true
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= 33) {
            // Above the default priority: on Android 14+ the Slint backend registers its own
            // callback, which finishes the activity when the UI does not use the Back key.
            val callback = OnBackInvokedCallback { goBack() }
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
        if (savedInstanceState == null) {
            // Copies of opened files left by an earlier start that never got to the library.
            File(cacheDir, OPENED_FOLDER).deleteRecursively()
        }
        // A link or a workout file that started the app. Not again when the system recreates
        // the activity, and not when the app is reopened from the list of recent apps: each
        // is good once.
        val fromHistory = intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
        if (savedInstanceState == null && !fromHistory) {
            handleIntent(intent)
        }
    }

    /**
     * A link or a workout file opened while the app runs: the activity is `singleTask`, so
     * the one instance gets it here and comes to the front; no second activity or task.
     */
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIntent(intent)
    }

    private fun handleIntent(intent: Intent?) {
        if (intent == null) {
            return
        }
        when (intent.action) {
            Intent.ACTION_VIEW -> when (intent.data?.scheme) {
                LINK_SCHEME -> handleLink(intent)
                ContentResolver.SCHEME_CONTENT -> {
                    val uri = intent.data ?: return
                    intent.data = null
                    openWorkoutFile(uri)
                }
            }
            Intent.ACTION_SEND -> {
                val uri = sharedStream(intent) ?: return
                intent.removeExtra(Intent.EXTRA_STREAM)
                if (uri.scheme == ContentResolver.SCHEME_CONTENT) {
                    openWorkoutFile(uri)
                }
            }
        }
    }

    /** The one document an `ACTION_SEND` carries, if any. */
    private fun sharedStream(intent: Intent): Uri? =
        if (Build.VERSION.SDK_INT >= 33) {
            intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableExtra(Intent.EXTRA_STREAM)
        }

    /**
     * Phone transfer: hands the text of a `fennecpace://data` link (one QR code of a computer's
     * "Send to phone") to the native side, which checks it, collects the codes of one set and
     * asks the user before it imports. An old `fennecpace://receive` link goes the same way and
     * gets a sentence. `fennecpace://sync` and `fennecpace://join` links connect the app to the
     * user's own sync server; the native side asks first. Anything else is ignored. The link holds the user's data: it is not
     * logged, and it is dropped from the activity's intent.
     */
    private fun handleLink(intent: Intent) {
        val data = intent.data ?: return
        if (data.scheme != LINK_SCHEME) {
            return
        }
        nativeTransferLink(data.toString().take(MAX_LINK_CHARS))
        intent.data = null
    }

    private external fun nativeTransferLink(link: String)

    override fun onResume() {
        super.onResume()
        // The user may have changed the permission in the system settings meanwhile.
        reportPermission()
    }

    @Deprecated("Android 12 and older only; newer versions use the OnBackInvokedCallback")
    override fun onBackPressed() {
        goBack()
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
        if (requestCode == REQUEST_FOOT_POD) {
            footPodAnswered()
        }
        if (requestCode == REQUEST_CAMERA) {
            cameraAnswered()
        }
    }

    override fun onDestroy() {
        if (Build.VERSION.SDK_INT >= 33) {
            backCallback?.let { onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it) }
        }
        shutDownSpeech()
        FootPodServer.stop()
        if (RunState.onBelt(runState)) {
            // Without buttons: a press would wait for this thread, which waits below.
            RunService.show(this, RunState.CLOSING)
        }
        // Waits until the native library has ended. During a run that is after it has stopped
        // the belt (the app was swiped away), so the service has to outlive this call: without
        // it Android ends the process at once and the belt runs on.
        super.onDestroy()
        RunService.stop(this)
    }

    // --- leaving the app during a run ----------------------------------------------------------

    /** A [RunState]. Main thread only. */
    private var runState = RunState.NONE

    /**
     * Back: inside the app first. The library answers with [leaveApp] when there is nothing to
     * go back to; while it has no window, Back leaves at once.
     */
    private fun goBack() {
        if (!nativeBack()) {
            leaveForBackground()
        }
    }

    /** Called from native code, on its thread: Back had nothing to go back to. */
    @Suppress("unused")
    fun leaveApp() {
        runOnUiThread { leaveForBackground() }
    }

    private external fun nativeBack(): Boolean

    /** Leaves the app without ending it; during a run the small window stays. */
    private fun leaveForBackground() {
        if (!enterSmallWindow()) {
            moveTaskToBack(true)
        }
    }

    /** Home or another app. From Android 12 on the system opens the small window by itself. */
    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (Build.VERSION.SDK_INT < 31) {
            enterSmallWindow()
        }
    }

    private fun hasSmallWindow(): Boolean =
        packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

    /** Whether the small window opened. The user can forbid it in the system settings. */
    private fun enterSmallWindow(): Boolean {
        if (!RunState.onBelt(runState) || !hasSmallWindow()) {
            return false
        }
        return try {
            enterPictureInPictureMode(smallWindowParams())
        } catch (e: IllegalStateException) {
            Log.w(TAG, "no small window", e)
            false
        }
    }

    private fun smallWindowParams(): PictureInPictureParams {
        val builder = PictureInPictureParams.Builder()
            .setAspectRatio(Rational(4, 3))
            .setActions(
                RunButtons.offered(runState).map { button ->
                    val label = getString(button.label)
                    RemoteAction(Icon.createWithResource(this, button.icon), label, label, button.intent(this))
                },
            )
        if (Build.VERSION.SDK_INT >= 31) {
            builder.setAutoEnterEnabled(RunState.onBelt(runState))
            builder.setSeamlessResizeEnabled(false)
        }
        return builder.build()
    }

    override fun onPictureInPictureModeChanged(active: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(active, newConfig)
        nativeSmallWindow(active)
    }

    private external fun nativeSmallWindow(active: Boolean)

    /**
     * Called by the native library (on its own thread) when the state of the run changes: a
     * [RunState]. Without the
     * Bluetooth permission there is no treadmill link to keep, and Android 14+ refuses this
     * service type, so it is not started then.
     */
    @Suppress("unused")
    fun setRunState(state: Int) {
        runOnUiThread {
            if (isDestroyed) {
                return@runOnUiThread
            }
            runState = state
            if (state == RunState.NONE) {
                RunService.stop(this)
            } else if (hasBluetoothPermission()) {
                RunService.show(this, state)
            }
            if (hasSmallWindow()) {
                try {
                    setPictureInPictureParams(smallWindowParams())
                } catch (e: IllegalStateException) {
                    Log.w(TAG, "no small window", e)
                }
            }
        }
    }

    /**
     * Called by the native library (on its own thread) with a file it wrote below
     * `files/reports/`, the file's MIME type and its kind (`check`: a report of the check,
     * `debug`: the debug info zip, `run`: a run as FIT or TCX, `data`: the user's data file,
     * `workouts`: workouts to share;
     * the keys of `FileKind` in `crates/app/src/export.rs`; `licences`: the list of every
     * licence text, from Settings, About, "Licences"): opens the system share sheet for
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
                "workouts" -> R.string.share_workouts
                "licences" -> R.string.share_licences
                else -> R.string.share_file
            }
            startActivity(Intent.createChooser(send, getString(title)))
        }
    }

    /**
     * Called by the native library (on its own thread) when the display should stay on (a run
     * is open and the setting is on) or may dim again. Sets or clears the window's
     * FLAG_KEEP_SCREEN_ON on the UI thread; no permission is needed.
     */
    @Suppress("unused")
    fun setKeepScreenOn(on: Boolean) {
        runOnUiThread {
            if (on) {
                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            } else {
                window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
        }
    }

    /** [setPinned] asked for the pin. Main thread only. */
    private var pinAsked = false

    /**
     * Called by the native library (on its own thread) when the app should be pinned to the
     * screen (a run opened, the belt stands still, the setting is on) or let go again. The
     * system asks the user; a "no" leaves the run as it is. A pin the user made by hand is
     * neither asked for again nor taken away.
     */
    @Suppress("unused")
    fun setPinned(on: Boolean) {
        runOnUiThread {
            if (isDestroyed) {
                return@runOnUiThread
            }
            val state = getSystemService(ActivityManager::class.java).lockTaskModeState
            Log.i(TAG, "pin: wanted $on, state $state")
            try {
                if (on) {
                    if (state == ActivityManager.LOCK_TASK_MODE_NONE) {
                        startLockTask()
                        pinAsked = true
                    }
                } else if (pinAsked) {
                    pinAsked = false
                    if (state != ActivityManager.LOCK_TASK_MODE_NONE) {
                        stopLockTask()
                    }
                }
            } catch (e: RuntimeException) {
                Log.w(TAG, "pin refused", e)
            }
        }
    }

    // --- voice cues --------------------------------------------------------------------------

    /** The text-to-speech engine; started by the first sentence, so only with voice cues on. */
    private var tts: TextToSpeech? = null

    /** [tts] finished starting and speaks English. */
    private var ttsReady = false

    /** The newest sentence that arrived while [tts] was starting. Older ones are out of date. */
    private var ttsPending: String? = null

    /** Number of the last sentence handed to [tts], to release the audio focus only after it. */
    private var utterance = 0L

    private var focus: AudioFocusRequest? = null

    private val speechAttributes: AudioAttributes by lazy {
        AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_ASSISTANCE_NAVIGATION_GUIDANCE)
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .build()
    }

    /**
     * Called by the native library (on its own thread) with a voice cue to say, in English. A
     * newer sentence cuts off the one being said (`QUEUE_FLUSH`); other audio (music) ducks
     * while it speaks. Speech is output only: if there is no engine, or it has no English, the
     * app stays silent and nothing is reported back.
     */
    @Suppress("unused")
    fun speak(text: String) {
        runOnUiThread {
            if (isDestroyed) {
                return@runOnUiThread
            }
            val engine = tts
            when {
                engine == null -> {
                    ttsPending = text
                    // Posted, never called at once: without an engine the constructor itself
                    // reports the failure, before [tts] is set.
                    tts = TextToSpeech(this) { status ->
                        Handler(Looper.getMainLooper()).post { onSpeechReady(status) }
                    }
                }
                !ttsReady -> ttsPending = text
                else -> say(engine, text)
            }
        }
    }

    /** Called by the native library (on its own thread): stop speaking at once. */
    @Suppress("unused")
    fun stopSpeaking() {
        runOnUiThread {
            ttsPending = null
            tts?.stop()
            releaseFocus()
        }
    }

    /** Gives the focus back once a sentence of the built-in voice has played. */
    private val focusTimer: Handler by lazy { Handler(Looper.getMainLooper()) }

    /**
     * Called by the native library (on its speech thread) right before a sentence of the
     * built-in voice plays through the app's own audio output: take the audio focus with
     * ducking for [ms] milliseconds, as for the system's speech, so music gets quieter
     * meanwhile. 0: give it back now (the sentence could not be played).
     */
    @Suppress("unused")
    fun duckFor(ms: Long) {
        runOnUiThread {
            // A newer sentence (either voice) owns the focus from here on.
            utterance += 1
            val mine = utterance
            focusTimer.removeCallbacksAndMessages(null)
            if (ms <= 0) {
                releaseFocus()
            } else {
                requestFocus()
                focusTimer.postDelayed({ if (utterance == mine) releaseFocus() }, ms)
            }
        }
    }

    private fun onSpeechReady(status: Int) {
        val engine = tts ?: return
        val language = if (status == TextToSpeech.SUCCESS) engine.setLanguage(Locale.US) else null
        if (language == null ||
            language == TextToSpeech.LANG_MISSING_DATA ||
            language == TextToSpeech.LANG_NOT_SUPPORTED
        ) {
            // No engine, or no English: stay silent. The next sentence tries again.
            engine.shutdown()
            tts = null
            ttsPending = null
            return
        }
        engine.setAudioAttributes(speechAttributes)
        engine.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
            override fun onStart(utteranceId: String?) {}

            override fun onDone(utteranceId: String?) = finished(utteranceId)

            @Deprecated("Replaced by onError(String, Int) in the framework")
            override fun onError(utteranceId: String?) = finished(utteranceId)

            override fun onError(utteranceId: String?, errorCode: Int) = finished(utteranceId)

            override fun onStop(utteranceId: String?, interrupted: Boolean) =
                finished(utteranceId)
        })
        ttsReady = true
        ttsPending?.let { say(engine, it) }
        ttsPending = null
    }

    private fun say(engine: TextToSpeech, text: String) {
        utterance += 1
        requestFocus()
        if (engine.speak(text, TextToSpeech.QUEUE_FLUSH, null, "cue-$utterance") !=
            TextToSpeech.SUCCESS
        ) {
            releaseFocus()
        }
    }

    /** A sentence ended (on a binder thread): give the focus back unless a newer one runs. */
    private fun finished(utteranceId: String?) {
        runOnUiThread {
            if (utteranceId == "cue-$utterance") {
                releaseFocus()
            }
        }
    }

    private fun requestFocus() {
        val manager = getSystemService(AudioManager::class.java) ?: return
        val request = focus ?: AudioFocusRequest.Builder(
            AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK,
        )
            .setAudioAttributes(speechAttributes)
            .build()
            .also { focus = it }
        manager.requestAudioFocus(request)
    }

    private fun releaseFocus() {
        val request = focus ?: return
        getSystemService(AudioManager::class.java)?.abandonAudioFocusRequest(request)
    }

    private fun shutDownSpeech() {
        focusTimer.removeCallbacksAndMessages(null)
        releaseFocus()
        tts?.shutdown()
        tts = null
        ttsReady = false
        ttsPending = null
    }

    /**
     * Called by the native library (on its controller thread) when the user taps Import in
     * Settings > Your data: opens the system's document picker. Exactly one of the three
     * `nativeDataFile*` methods answers, from [onActivityResult] or right here. No storage
     * permission is needed: the picker grants read access to the chosen document only.
     */
    @Suppress("unused")
    fun pickDataFile() {
        val pick = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            // Providers label a JSON file inconsistently (`application/json`, `text/plain`,
            // `application/octet-stream`): JSON first, anything as the fallback. The library
            // checks the content, not the label.
            type = "*/*"
            putExtra(Intent.EXTRA_MIME_TYPES, arrayOf(DATA_MIME, "*/*"))
        }
        runOnUiThread {
            try {
                startActivityForResult(pick, REQUEST_DATA_FILE)
            } catch (e: ActivityNotFoundException) {
                nativeDataFileFailed("", "no app on this device can pick a file")
            }
        }
    }

    // The framework Activity's result callback: NativeActivity is no ComponentActivity, so the
    // Activity Result API of AndroidX is not available.
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQUEST_DATA_FILE) {
            return
        }
        val uri = data?.data
        if (resultCode != RESULT_OK || uri == null) {
            nativeDataFileCancelled()
            return
        }
        // Up to 128 MB: off the UI thread.
        thread(name = "fennecpace-import") { copyDataFile(uri) }
    }

    /**
     * Copies the chosen document into `cache/import/` (at most [MAX_IMPORT_BYTES]) and hands
     * the copy to the library, which reads, checks and then removes it. Any earlier copy is
     * removed first.
     */
    private fun copyDataFile(uri: Uri) {
        val folder = File(cacheDir, IMPORT_FOLDER)
        folder.deleteRecursively()
        val copy = File(folder, IMPORT_COPY)
        var name = ""
        val failure: String? = try {
            val (shown, size) = describe(uri)
            name = shown
            copyInto(uri, size, copy)
        } catch (e: Exception) {
            // IOException, SecurityException (grant gone), IllegalArgumentException (bad uri).
            e.message ?: e.javaClass.simpleName
        }
        if (failure == null) {
            nativeDataFilePicked(copy.path, name)
        } else {
            copy.delete()
            nativeDataFileFailed(name, failure)
        }
    }

    /**
     * Copies the document at [uri] (of [size] bytes, if the provider knows) into [copy], at
     * most [MAX_IMPORT_BYTES]: null, or why not. Never reads more than that from the stream.
     */
    private fun copyInto(uri: Uri, size: Long?, copy: File): String? {
        if (size != null && size > MAX_IMPORT_BYTES) {
            return tooBig()
        }
        copy.parentFile?.mkdirs()
        val input = contentResolver.openInputStream(uri)
            ?: throw IOException("the file could not be opened")
        val complete = input.use { source ->
            copy.outputStream().use { target -> copyAtMost(source, target) }
        }
        return if (complete) null else tooBig()
    }

    // --- workout files from other apps ("Open with", "Share") ----------------------------

    /**
     * A document another app opened or shared with this one: the read grant came with the
     * intent. Copied off the UI thread, as for the picker.
     */
    private fun openWorkoutFile(uri: Uri) {
        thread(name = "fennecpace-open-with") { copyOpenedFile(uri) }
    }

    /**
     * Copies the document into `cache/opened/` under a name of its own (several may be on
     * their way; the library removes each copy once read or refused) and hands it to the
     * library, which decides whether it may be offered now and checks it exactly as a picked
     * workout file. A document whose name is not a workout file's is not copied: the library
     * gets its name only (empty path) and says so. The name is used for nothing else.
     */
    private fun copyOpenedFile(uri: Uri) {
        var name = ""
        var copy: File? = null
        val failure: String? = try {
            val (shown, size) = describe(uri)
            name = shown
            val extension = openedExtension(name)
            if (extension == null) {
                nativeWorkoutFileOpened("", name)
                return
            }
            val target = File(
                File(cacheDir, OPENED_FOLDER),
                "${System.currentTimeMillis()}-${openedCount.incrementAndGet()}.$extension",
            )
            copy = target
            copyInto(uri, size, target)
        } catch (e: Exception) {
            // IOException, SecurityException (grant gone), IllegalArgumentException (bad uri).
            e.message ?: e.javaClass.simpleName
        }
        val made = copy
        if (failure == null && made != null) {
            nativeWorkoutFileOpened(made.path, name)
        } else {
            made?.delete()
            nativeWorkoutFileOpenFailed(name, failure ?: "the file could not be copied")
        }
    }

    private external fun nativeWorkoutFileOpened(path: String, name: String)

    private external fun nativeWorkoutFileOpenFailed(name: String, reason: String)

    /** The document's display name and its size if the provider knows them. */
    private fun describe(uri: Uri): Pair<String, Long?> {
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        contentResolver.query(uri, columns, null, null, null)?.use { row ->
            if (row.moveToFirst()) {
                val nameAt = row.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                val sizeAt = row.getColumnIndex(OpenableColumns.SIZE)
                val name = if (nameAt >= 0 && !row.isNull(nameAt)) row.getString(nameAt) else null
                val size = if (sizeAt >= 0 && !row.isNull(sizeAt)) row.getLong(sizeAt) else null
                return Pair(name ?: uri.lastPathSegment.orEmpty(), size)
            }
        }
        return Pair(uri.lastPathSegment.orEmpty(), null)
    }

    // --- updates (Settings, About) -------------------------------------------------------------

    /**
     * Called by the native library (on an updater thread, only after the user tapped "Update
     * now" and outside a run) with an APK it downloaded below `files/updates/` and checked
     * against the release's SHA256SUMS: hands it to the system installer, where the user
     * confirms. If the user has not yet allowed installs from this app, the system setting for
     * that opens instead; the next tap on "Update now" goes on from there.
     */
    @Suppress("unused")
    fun installUpdate(path: String) {
        val uri = FileProvider.getUriForFile(this, "$packageName$REPORTS_AUTHORITY", File(path))
        runOnUiThread {
            try {
                if (!packageManager.canRequestPackageInstalls()) {
                    startActivity(
                        Intent(
                            Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                            Uri.parse("package:$packageName"),
                        ),
                    )
                } else {
                    val install = Intent(Intent.ACTION_VIEW).apply {
                        setDataAndType(uri, APK_MIME)
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                    startActivity(install)
                }
            } catch (e: ActivityNotFoundException) {
                // No installer or settings screen: nothing is changed.
            }
        }
    }

    /** Called by the native library (on an updater thread): opens a release page. */
    @Suppress("unused")
    fun openUrl(url: String) {
        runOnUiThread {
            try {
                startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
            } catch (e: ActivityNotFoundException) {
                // No browser: nothing happens.
            }
        }
    }

    // --- foot pod ("Send speed to a watch") ---------------------------------------------------

    /**
     * Called by the native library (on its controller thread) to start the foot pod
     * ([FootPodServer]). Asks for the permissions it needs first (Android 12+: advertise and
     * connect, "Nearby devices"); a refusal is reported as "permission refused", and the
     * library's Allow button calls this again.
     */
    @Suppress("unused")
    fun footPodStart() {
        runOnUiThread {
            if (hasFootPodPermission()) {
                FootPodServer.start(applicationContext)
            } else {
                requestPermissions(footPodPermissions(), REQUEST_FOOT_POD)
            }
        }
    }

    /** Called by the native library (on its controller thread): stop the foot pod. */
    @Suppress("unused")
    fun footPodStop() {
        FootPodServer.stop()
    }

    /** Called by the native library (on its controller thread) with one RSC Measurement. */
    @Suppress("unused")
    fun footPodSend(measurement: ByteArray) {
        FootPodServer.send(measurement)
    }

    private fun hasFootPodPermission(): Boolean =
        footPodPermissions().all { checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }

    private fun footPodAnswered() {
        if (hasFootPodPermission()) {
            FootPodServer.start(applicationContext)
        } else {
            FootPodServer.refused()
        }
    }

    // --- "Scan codes" (phone transfer) --------------------------------------------------------

    /**
     * Called by the native library once at start: whether the phone has a camera. Without
     * one the app offers no scanner. The manifest does not require a camera.
     */
    @Suppress("unused")
    fun hasCamera(): Boolean = packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)

    /**
     * Called by the native library (on its controller thread) when the user taps "Scan codes"
     * and receiving is possible now: asks for the camera permission at this moment if it is
     * not granted, then opens [ScannerActivity]. A refusal goes back as
     * [CodeScan.EVENT_DENIED] or, when the system will not ask again,
     * [CodeScan.EVENT_DENIED_FOR_GOOD].
     */
    @Suppress("unused")
    fun openScanner() {
        runOnUiThread {
            if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                startScanner()
            } else {
                requestPermissions(arrayOf(Manifest.permission.CAMERA), REQUEST_CAMERA)
            }
        }
    }

    /**
     * Called by the native library (on its controller thread) with what the scanner shows for
     * a code it decoded, and whether it closes. Dropped when no scanner is open.
     */
    @Suppress("unused")
    fun scanAnswer(line: String, finish: Boolean) {
        runOnUiThread { CodeScan.current?.get()?.show(line, finish) }
    }

    private fun startScanner() {
        try {
            startActivity(Intent(this, ScannerActivity::class.java))
        } catch (e: ActivityNotFoundException) {
            CodeScan.nativeScannerEvent(CodeScan.EVENT_CAMERA_FAILED)
        }
    }

    private fun cameraAnswered() {
        when {
            checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED ->
                startScanner()
            // Refused, and the system would ask again next time.
            shouldShowRequestPermissionRationale(Manifest.permission.CAMERA) ->
                CodeScan.nativeScannerEvent(CodeScan.EVENT_DENIED)
            // "Don't ask again", or refused twice: only the system's settings can allow it.
            else -> CodeScan.nativeScannerEvent(CodeScan.EVENT_DENIED_FOR_GOOD)
        }
    }

    private external fun nativeDataFilePicked(path: String, name: String)

    private external fun nativeDataFileFailed(name: String, reason: String)

    private external fun nativeDataFileCancelled()

    private fun reportPermission() {
        nativeBluetoothPermission(hasBluetoothPermission())
    }

    private fun hasBluetoothPermission(): Boolean =
        bluetoothPermissions().all {
            checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED
        }

    private external fun nativeBluetoothPermission(granted: Boolean)

    private companion object {
        const val TAG = "FennecPace"
        const val LIBRARY = "fennecpace_android"
        const val LINK_SCHEME = "fennecpace"

        // More than any real link has (2,504 characters for a full code); the native side
        // refuses longer ones.
        const val MAX_LINK_CHARS = 4096
        const val REQUEST_PERMISSIONS = 1

        /** Suffix of the FileProvider authority in the manifest (after the application id). */
        const val REPORTS_AUTHORITY = ".reports"

        const val REQUEST_DATA_FILE = 2

        /** MIME type of a data file. */
        const val DATA_MIME = "application/json"

        /** MIME type of an APK, for the system installer. */
        const val APK_MIME = "application/vnd.android.package-archive"

        /**
         * Largest document copied for an import: 128 MB. An export of 500 one-hour runs is 30
         * to 60 MB. `MAX_DOCUMENT_BYTES` in `crates/app-android/src/pick.rs` is the same number.
         */
        const val MAX_IMPORT_BYTES = 128L * 1024 * 1024

        /** Folder in the cache dir that holds the copy of the document being imported. */
        const val IMPORT_FOLDER = "import"
        const val IMPORT_COPY = "data.json"

        /** Folder in the cache dir that holds copies of workout files other apps opened. */
        const val OPENED_FOLDER = "opened"

        /**
         * A workout file's extension: `EXTENSION` in `crates/app/src/workout_file.rs`. Only
         * to skip copying what cannot be one; the library checks the name again.
         */
        const val WORKOUT_EXTENSION = "fpworkouts"

        /** Numbers the copies of opened files within this process. */
        val openedCount = AtomicLong()

        /** A run file's extension: `EXTENSION` in `crates/app/src/run_file.rs`. */
        const val RUN_EXTENSION = "fprun"

        /** A Zwift workout file's extension: `EXTENSION` in `crates/app/src/zwo.rs`. */
        const val ZWO_EXTENSION = "zwo"

        /** The extension of a recorded track or a route: `EXTENSION` in `crates/app/src/gpx.rs`. */
        const val GPX_EXTENSION = "gpx"

        /**
         * The extension of a file the app takes from outside, if [name] ends in one (any case)
         * after a name of at least one character: a workout file's or a run file's. `null`:
         * none of them, the document is not copied.
         */
        fun openedExtension(name: String): String? {
            val dot = name.lastIndexOf('.')
            if (dot <= 0) {
                return null
            }
            val extension = name.substring(dot + 1)
            return listOf(WORKOUT_EXTENSION, ZWO_EXTENSION, GPX_EXTENSION, RUN_EXTENSION)
                .firstOrNull { it.equals(extension, ignoreCase = true) }
        }

        fun tooBig(): String = "the file is too big (more than ${MAX_IMPORT_BYTES / (1024 * 1024)} MB)"

        /** Copies at most [MAX_IMPORT_BYTES]; false if the source has more. */
        fun copyAtMost(source: InputStream, target: OutputStream): Boolean {
            val buffer = ByteArray(64 * 1024)
            var total = 0L
            while (true) {
                val read = source.read(buffer)
                if (read < 0) {
                    return true
                }
                total += read
                if (total > MAX_IMPORT_BYTES) {
                    return false
                }
                target.write(buffer, 0, read)
            }
        }

        /** What scanning and connecting need on this Android version. */
        fun bluetoothPermissions(): Array<String> =
            if (Build.VERSION.SDK_INT >= 31) {
                arrayOf(Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_CONNECT)
            } else {
                arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
            }

        const val REQUEST_FOOT_POD = 3

        const val REQUEST_CAMERA = 4

        /**
         * What the foot pod needs on this Android version and has to ask for: Android 12+
         * advertise and connect; below, the install-time BLUETOOTH and BLUETOOTH_ADMIN only.
         */
        fun footPodPermissions(): Array<String> =
            if (Build.VERSION.SDK_INT >= 31) {
                arrayOf(Manifest.permission.BLUETOOTH_ADVERTISE, Manifest.permission.BLUETOOTH_CONNECT)
            } else {
                arrayOf()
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
