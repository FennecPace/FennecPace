//! The one way from this library into the activity (`MainActivity.kt`).

use jni::objects::JObject;
use slint::android::AndroidApp;

/// Runs `call` with the activity, on the calling thread (attached to the JVM).
pub fn call_activity<T>(
    app: &AndroidApp,
    call: impl FnOnce(&mut jni::Env<'_>, &JObject<'_>) -> jni::errors::Result<T>,
) -> jni::errors::Result<T> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: the pointer is a global reference to the activity, valid on every thread. The
        // glue (android-activity 0.6) keeps it until the last `AndroidApp` is dropped, and
        // `app` is borrowed for the whole call.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        call(env, &activity)
    })
}
