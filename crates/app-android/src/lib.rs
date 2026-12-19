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
//! - Android lets nobody keep the user in the app. During a run, leaving it opens a small
//!   picture-in-picture window, and that window and the run notification have Pause and Stop
//!   (`run_buttons`). Swiping the app away stops the belt as Stop does before the app ends.
//! - "Import data" opens the system's document picker (`pick`): the activity copies the chosen
//!   document into its cache and hands the copy back here; it is checked exactly as on the
//!   desktop.
//! - "Open with" and "Share" on a workout file in another app (`opened`): the activity copies
//!   the document as for the picker and hands the copy here; it goes the picker's way from
//!   there (`fennecpace::open_with`), up to the same import sheet.
//! - Device transfer (feature `phone-transfer`): the system opens a `fennecpace://data` link,
//!   read by the camera from a QR code another device shows, in the activity; it hands the text
//!   here (`link`), the app collects the codes of one set and asks the user before it imports.
//!   "Send to another device" shows the codes here as on a desktop. "Scan codes" opens the app's own
//!   camera scanner (`scan`, `ScannerActivity.kt`) where the phone has a camera; its codes
//!   take the same way to the same collection.
//! - "Send speed to a watch" (feature `foot-pod`) runs the app's own GATT server and advertiser
//!   (`foot_pod`, `FootPodServer.kt`): the phone acts as a foot pod. Desktops have none.
//! - Updates (Settings, "About"): the APK of a newer release is downloaded into the app's own
//!   storage, checked against the release's `SHA256SUMS` and handed to the system installer
//!   (`update`); the user confirms there.
//! - Voice cues: the built-in voice runs here too (`voice`), but no voice ships in the APK:
//!   each is downloaded on the user's tap, and the system's text to speech speaks until then
//!   and whenever the built-in voice cannot.
//!
//! On every other target this library is empty, so host builds and checks are not affected.

#[cfg(target_os = "android")]
mod activity;
#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod back;
#[cfg(target_os = "android")]
mod foot_pod;
#[cfg(target_os = "android")]
mod link;
#[cfg(target_os = "android")]
mod opened;
#[cfg(target_os = "android")]
mod pick;
#[cfg(target_os = "android")]
mod run_buttons;
#[cfg(target_os = "android")]
mod scan;
#[cfg(target_os = "android")]
mod update;
#[cfg(target_os = "android")]
mod voice;
