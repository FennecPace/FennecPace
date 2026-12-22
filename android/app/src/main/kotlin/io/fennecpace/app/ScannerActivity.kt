package io.fennecpace.app

import android.app.Activity
import android.os.Build
import android.os.Bundle
import android.util.TypedValue
import android.view.Gravity
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import com.google.zxing.BarcodeFormat
import com.journeyapps.barcodescanner.BarcodeCallback
import com.journeyapps.barcodescanner.BarcodeView
import com.journeyapps.barcodescanner.CameraPreview
import com.journeyapps.barcodescanner.DefaultDecoderFactory
import java.lang.ref.WeakReference

/**
 * "Scan codes" (phone transfer): a full-screen camera preview that decodes QR codes one after
 * another, a line of status text in a fixed place and a Cancel button. Opened by
 * [MainActivity.openScanner] once the camera permission is granted.
 *
 * Thin on purpose: every decoded text goes to the native library ([CodeScan.nativeScanned]),
 * which drops what is not a code of the app and repeats of the code still in view, adds the
 * rest to the same collection as a link from the system camera, and answers through
 * [MainActivity.scanAnswer] with the line to show and whether to close ("All 3 scanned": the
 * app shows its import sheet next). The activity keeps no decoded text and logs none.
 */
class ScannerActivity : Activity() {

    private var preview: BarcodeView? = null
    private lateinit var status: TextView

    /** The library was told why the scanner closed. */
    private var reported = false

    private var backCallback: OnBackInvokedCallback? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState != null) {
            // Recreated by the system after the app was gone: the codes collected went with
            // it, and the library may not be loaded. Back to the app.
            reported = true
            finish()
            return
        }
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val camera = BarcodeView(this).apply {
            decoderFactory = DefaultDecoderFactory(listOf(BarcodeFormat.QR_CODE))
            addStateListener(object : CameraPreview.StateListener {
                override fun previewSized() {}
                override fun previewStarted() {}
                override fun previewStopped() {}
                override fun cameraError(error: Exception) = close(CodeScan.EVENT_CAMERA_FAILED)
                override fun cameraClosed() {}
            })
        }
        preview = camera
        status = TextView(this).apply {
            setText(R.string.scan_hint)
            setTextColor(getColor(android.R.color.white))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f)
            gravity = Gravity.CENTER
            // Two lines always: a longer or shorter answer moves nothing.
            setLines(2)
            maxLines = 2
        }
        val cancel = Button(this).apply {
            setText(R.string.scan_cancel)
            setOnClickListener { close(CodeScan.EVENT_CANCELLED) }
        }
        val pad = (24 * resources.displayMetrics.density).toInt()
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(getColor(R.color.background))
            setPadding(pad, pad, pad, pad)
            addView(status, LinearLayout.LayoutParams(MATCH, WRAP))
            addView(cancel, LinearLayout.LayoutParams(MATCH, WRAP).apply { topMargin = pad / 2 })
        }
        setContentView(
            FrameLayout(this).apply {
                addView(camera, FrameLayout.LayoutParams(MATCH, MATCH))
                addView(bar, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.BOTTOM))
            },
        )
        // Back closes the scanner as Cancel does. Android 13+ says it was Back; older versions
        // finish the activity themselves, which [onDestroy] reports as cancelled.
        if (Build.VERSION.SDK_INT >= 33) {
            val callback = OnBackInvokedCallback { close(CodeScan.EVENT_BACK) }
            onBackInvokedDispatcher.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                callback,
            )
            backCallback = callback
        }
        camera.decodeContinuous(BarcodeCallback { result ->
            // One more may be under way when the scanner closes: it would start a new set.
            if (reported) return@BarcodeCallback
            val text = result.text ?: return@BarcodeCallback
            CodeScan.nativeScanned(text)
        })
        CodeScan.current = WeakReference(this)
        CodeScan.nativeScannerEvent(CodeScan.EVENT_OPENED)
    }

    override fun onResume() {
        super.onResume()
        preview?.resume()
    }

    override fun onPause() {
        preview?.pause()
        super.onPause()
    }

    override fun onDestroy() {
        if (Build.VERSION.SDK_INT >= 33) {
            backCallback?.let { onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it) }
        }
        if (CodeScan.current?.get() === this) {
            CodeScan.current = null
        }
        // Closed some other way (Back before Android 13, the system ended it): the library
        // hears of it all the same.
        if (!reported) {
            reported = true
            CodeScan.nativeScannerEvent(CodeScan.EVENT_CANCELLED)
        }
        super.onDestroy()
    }

    /** The library's answer to a code: shown in the status line; [finish] closes. */
    fun show(line: String, finish: Boolean) {
        if (isFinishing) {
            return
        }
        status.text = line
        if (finish) {
            close(CodeScan.EVENT_FINISHED)
        }
    }

    private fun close(event: Int) {
        if (!reported) {
            reported = true
            CodeScan.nativeScannerEvent(event)
        }
        preview?.pause()
        finish()
    }

    private companion object {
        const val MATCH = ViewGroup.LayoutParams.MATCH_PARENT
        const val WRAP = ViewGroup.LayoutParams.WRAP_CONTENT
    }
}
