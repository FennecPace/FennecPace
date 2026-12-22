//! The one way from this library into the activity (`MainActivity.kt`).

use jni::objects::{JObject, JString, JValue};
use jni::signature::MethodSignature;
use jni::strings::JNIStr;
use jni::{EnvUnowned, jni_sig};
use slint::android::AndroidApp;

/// The activity, as a field of what calls it.
#[derive(Clone)]
pub struct Activity(pub AndroidApp);

impl std::fmt::Debug for Activity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Activity")
    }
}

impl Activity {
    /// Calls the method `name` without arguments, which returns nothing.
    pub fn call(&self, name: &'static JNIStr) -> jni::errors::Result<()> {
        self.call_with(name, jni_sig!("()V"), &[])
    }

    /// Calls the method `name` with one text, which returns nothing.
    pub fn call_with_text(&self, name: &'static JNIStr, text: &str) -> jni::errors::Result<()> {
        call_activity(&self.0, |env, activity| {
            let text = env.new_string(text)?;
            env.call_method(
                activity,
                name,
                jni_sig!("(Ljava/lang/String;)V"),
                &[JValue::Object(&text)],
            )?;
            Ok(())
        })
    }

    /// Calls the method `name` of signature `sig` with `args`, and drops what it returns.
    pub fn call_with(
        &self,
        name: &'static JNIStr,
        sig: MethodSignature<'static, 'static>,
        args: &[JValue<'_>],
    ) -> jni::errors::Result<()> {
        call_activity(&self.0, |env, activity| {
            env.call_method(activity, name, sig, args)?;
            Ok(())
        })
    }
}

/// The Java string as a Rust string; `None` if it cannot be read (logged).
pub fn text<'caller>(env: &mut EnvUnowned<'caller>, text: &JString<'caller>) -> Option<String> {
    env.with_env(|env| -> jni::errors::Result<_> { Ok(Some(text.try_to_string(env)?)) })
        .resolve::<jni::errors::LogErrorAndDefault>()
}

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
