package io.fennecpace.app

import java.lang.ref.WeakReference

/**
 * The bridge between [ScannerActivity] ("Scan codes", phone transfer) and the native library
 * (`crates/app-android/src/scan.rs`). Holds no data: each decoded text goes to the library at
 * once, which decides whether it is a code of the app at all, whether it is the code still in
 * view, and what the scanner shows.
 */
object CodeScan {
    // What happened to the scanner, as `ScanEvent::from_code` in
    // `crates/app/src/transfer/scan.rs` reads it.
    const val EVENT_OPENED = 1
    const val EVENT_DENIED = 2
    const val EVENT_DENIED_FOR_GOOD = 3
    const val EVENT_CANCELLED = 4
    const val EVENT_BACK = 5
    const val EVENT_FINISHED = 6
    const val EVENT_CAMERA_FAILED = 7

    /** The open scanner, if any; answers of the library go there. */
    @Volatile
    var current: WeakReference<ScannerActivity>? = null

    /** Every text the scanner decodes, any text; the library drops what is not the app's. */
    @JvmStatic
    external fun nativeScanned(text: String)

    /** One of the `EVENT_*` numbers. */
    @JvmStatic
    external fun nativeScannerEvent(event: Int)
}
