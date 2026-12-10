//! FennecPace for Android: the native library that the Android app (`android/`) loads.
//!
//! `android_main` is called by the activity glue on a thread of its own. It starts btleplug's
//! Java side and the Slint Android backend, opens the app window in the phone layout
//! (`Theme.compact`), attaches the same controller as the desktop app and runs the event loop
//! until the activity goes away.
//!
//! Differences from the desktop entry point (`fennecpace::run`):
//!
//! - Settings live in the app's internal data directory (private to the app, removed when it
//!   is uninstalled), not in `$XDG_CONFIG_HOME`.
//! - Feature overrides from the environment are not read: experimental features are switched
//!   on in Settings, as on the desktop.
//! - Standard output and error go to logcat (the activity glue forwards them), tag
//!   `RustStdoutStderr`.
//! - The activity (`MainActivity.kt`) asks for the Bluetooth permissions and reports the answer
//!   here; while a run is open it is told so, and keeps a foreground service running so the
//!   link survives a switched-off screen.
//!
//! On every other target this library is empty, so host builds and checks are not affected.

#[cfg(target_os = "android")]
mod android;
