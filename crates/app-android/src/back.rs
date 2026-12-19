//! The system's Back (the swipe from the edge, or the button): it goes back inside the app, and
//! only where there is nothing to go back to does it leave the app, as Home would (during a run
//! the small window stays). What "back" closes is decided by the UI (`AppRoot.go-back`).

use std::sync::{Mutex, PoisonError};

use fennecpace::ui;
use jni::{jni_sig, jni_str};
use slint::android::AndroidApp;

use crate::activity::call_activity;

static DOOR: Mutex<Option<(slint::Weak<ui::AppWindow>, AndroidApp)>> = Mutex::new(None);

/// Back goes to `window` from now on.
pub fn attach(window: slint::Weak<ui::AppWindow>, app: AndroidApp) {
    *DOOR.lock().unwrap_or_else(PoisonError::into_inner) = Some((window, app));
}

/// The window is going away: Back leaves the app.
pub fn detach() {
    *DOOR.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Called by `MainActivity.nativeBack()` on the activity's thread. True: the window answers,
/// and calls `MainActivity.leaveApp()` if there was nothing to go back to.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeBack(
    _env: *mut jni::sys::JNIEnv,
    _this: jni::sys::jobject,
) -> jni::sys::jboolean {
    let door = DOOR.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let Some((window, app)) = door else {
        return false;
    };
    window
        .upgrade_in_event_loop(move |window| {
            if !window.invoke_go_back()
                && let Err(e) = leave_app(&app)
            {
                eprintln!("fennecpace: Back could not leave the app: {e}");
            }
        })
        .is_ok()
}

/// Calls `MainActivity.leaveApp()`. Runs in the event loop.
fn leave_app(app: &AndroidApp) -> jni::errors::Result<()> {
    call_activity(app, |env, activity| {
        env.call_method(activity, jni_str!("leaveApp"), jni_sig!("()V"), &[])?;
        Ok(())
    })
}
