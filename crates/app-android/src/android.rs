//! The Android entry point and the two small links to the activity (`MainActivity.kt`):
//! the Bluetooth permission answer (activity to Rust) and whether a run is open (Rust to
//! activity).
//!
//! Neither link sends anything to a treadmill: belt commands only ever come from the
//! controller's belt controller, exactly as on the desktop.

use std::cell::Cell;
use std::time::Duration;

use fennecpace::{Options, persist, ui};
use jni::objects::{JObject, JValue};
use jni::{jni_sig, jni_str};
use slint::ComponentHandle as _;
use slint::android::AndroidApp;

/// How often the UI thread looks whether a run is open, for the foreground service.
const RUN_POLL: Duration = Duration::from_millis(500);

/// Entry point, looked up by name by the activity glue. Returning finishes the activity.
#[allow(
    unsafe_code,
    reason = "the activity glue finds this function by its unmangled name"
)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    if let Err(error) = run(app) {
        eprintln!("fennecpace: {error}");
    }
}

/// Called by `MainActivity.nativeBluetoothPermission(boolean)` with the current answer, at
/// start and after every permission request.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_dardrai_fennecpace_MainActivity_nativeBluetoothPermission(
    _env: *mut jni::sys::JNIEnv,
    _this: jni::sys::jobject,
    granted: jni::sys::jboolean,
) {
    fennecpace_ble::android::set_permission(granted);
}

fn run(app: AndroidApp) -> Result<(), slint::PlatformError> {
    // On this thread the app's classes are visible, which btleplug's start needs. A failure
    // leaves the simulator usable; the Devices screen shows the reason on the next scan.
    if let Err(reason) = fennecpace_ble::android::init() {
        eprintln!("fennecpace: Bluetooth could not be started: {reason}");
    }
    let settings_path = app
        .internal_data_path()
        .map(|dir| dir.join(persist::FILE_NAME));
    if settings_path.is_none() {
        eprintln!("fennecpace: no internal data directory; settings are not saved");
    }
    slint::android::init(app.clone()).map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let window = ui::AppWindow::new()?;
    window.global::<ui::Theme>().set_compact(true);
    let options = Options {
        settings_path,
        features: None,
    };
    let controller = fennecpace::attach(&window, options)
        .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let _run_watch = watch_run(&window, app);
    let result = window.run();
    controller.shut_down();
    result
}

/// Tells the activity whenever a run opens or closes. The timer runs on the UI thread and only
/// reads the run mode the controller already shows.
fn watch_run(window: &ui::AppWindow, app: AndroidApp) -> slint::Timer {
    let weak = window.as_weak();
    let reported = Cell::new(None);
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, RUN_POLL, move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let active = window.global::<ui::Run>().get_mode() != ui::RunMode::None;
        if reported.get() == Some(active) {
            return;
        }
        match set_run_active(&app, active) {
            Ok(()) => reported.set(Some(active)),
            Err(error) => {
                eprintln!("fennecpace: could not tell the activity about the run: {error}")
            }
        }
    });
    timer
}

/// Calls `MainActivity.setRunActive(boolean)`.
fn set_run_active(app: &AndroidApp, active: bool) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: the glue keeps a global reference to the activity until `onDestroy` has been
        // handled, and the event loop (where this timer runs) has ended by then.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        env.call_method(
            &*activity,
            jni_str!("setRunActive"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(active)],
        )?;
        Ok(())
    })
}
