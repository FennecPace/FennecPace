//! Pause and Stop outside the app's window: in the run notification (`RunService.kt`) and in
//! the small picture-in-picture window (`MainActivity.kt`). Both send a broadcast inside the
//! app; `RunButtonReceiver` hands it here, on the main thread.
//!
//! A single tap counts: the system passes no touches on to the small window, so Stop cannot be
//! held there, and an unwanted stop is better than a missed one. Resume is not offered, as it
//! sets the belt moving. What is sent to the treadmill is decided by the controller, as for
//! the buttons on the run screen.
//!
//! The small window's view is switched on here too, on the system's word.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use fennecpace::{RunButtons, ui};
use slint::ComponentHandle as _;

/// A second Stop means "now, without the rest of the ramp". Within this time of the first it
/// is taken for a double tap and dropped.
const DOUBLE_TAP: Duration = Duration::from_millis(1500);

struct Door {
    buttons: Option<RunButtons>,
    window: Option<slint::Weak<ui::AppWindow>>,
    last_stop: Option<Instant>,
}

static DOOR: Mutex<Door> = Mutex::new(Door {
    buttons: None,
    window: None,
    last_stop: None,
});

/// The buttons work from now on.
pub fn attach(buttons: RunButtons, window: slint::Weak<ui::AppWindow>) {
    let mut door = DOOR.lock().unwrap_or_else(PoisonError::into_inner);
    door.buttons = Some(buttons);
    door.window = Some(window);
    door.last_stop = None;
}

/// The controller is going away: a button pressed now does nothing. A run still open is
/// stopped by the shutdown itself.
pub fn detach() {
    let mut door = DOOR.lock().unwrap_or_else(PoisonError::into_inner);
    door.buttons = None;
    door.window = None;
}

/// Called by `RunButtonReceiver.nativePause()`.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_RunButtonReceiver_nativePause(
    _env: *mut jni::sys::JNIEnv,
    _this: jni::sys::jobject,
) {
    let door = DOOR.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(buttons) = &door.buttons {
        buttons.pause();
    }
}

/// Called by `RunButtonReceiver.nativeStop()`.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_RunButtonReceiver_nativeStop(
    _env: *mut jni::sys::JNIEnv,
    _this: jni::sys::jobject,
) {
    let mut door = DOOR.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    if door
        .last_stop
        .is_some_and(|last| now.duration_since(last) < DOUBLE_TAP)
    {
        return;
    }
    if let Some(buttons) = &door.buttons {
        buttons.stop();
        door.last_stop = Some(now);
    }
}

/// Called by `MainActivity.nativeSmallWindow(boolean)` when the small window opens or closes.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeSmallWindow(
    _env: *mut jni::sys::JNIEnv,
    _this: jni::sys::jobject,
    active: jni::sys::jboolean,
) {
    let window = DOOR
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .window
        .clone();
    if let Some(window) = window {
        let _ = window.upgrade_in_event_loop(move |window| {
            window.global::<ui::SmallWindow>().set_active(active);
        });
    }
}
