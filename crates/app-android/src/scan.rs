//! "Scan codes" on Android: the app's own camera scanner as the app's [`CodeScanner`] (see
//! `fennecpace::transfer::scan`). A second way in for the phone transfer's codes beside the
//! system camera (`link`); both end in the same collector.
//!
//! The bridge, in order:
//!
//! 1. At start [`available`] asks `MainActivity.hasCamera()`: without a camera there is no
//!    scanner, and the app offers none.
//! 2. The model checked its refusals and asks to open ([`CodeScanner::open`]): this calls
//!    `MainActivity.openScanner()`, which asks for the camera permission at this moment, if
//!    it has to, and opens `ScannerActivity`. A refusal comes back as an event.
//! 3. `ScannerActivity` decodes QR codes one after another and hands each text to
//!    `CodeScan.nativeScanned` below, which passes it to the [`ScanDoor`]: only texts with the
//!    app's link scheme go on, the code still in view only once; the rest is dropped there
//!    without a word.
//! 4. The model takes the link as it takes one from the system camera and answers
//!    ([`CodeScanner::answer`]): `MainActivity.scanAnswer(String, boolean)` shows the line in
//!    the open scanner, which closes on `finish`.
//! 5. The scanner's states (opened, closed and why, the permission refused) come as numbers
//!    through `CodeScan.nativeScannerEvent`, read by `ScanEvent::from_code`.
//!
//! Neither side keeps a link: the activity hands each text on at once, and this side never
//! logs one. Nothing here reaches a treadmill.

use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use fennecpace::ScanDoor;
use fennecpace::transfer::scan::{CodeScanner, ScanAnswer, ScanEvent};
use jni::objects::{JObject, JString, JValue};
use jni::{EnvUnowned, jni_sig, jni_str};
use slint::android::AndroidApp;

/// The way to the controller while there is one. Codes and events that come without one are
/// dropped: the scanner was opened by an earlier controller.
static DOOR: Mutex<Option<ScanDoor>> = Mutex::new(None);

/// Codes and events go to `door` from now on.
pub fn attach(door: ScanDoor) {
    *DOOR.lock().unwrap_or_else(PoisonError::into_inner) = Some(door);
}

/// The controller is going away.
pub fn detach() {
    *DOOR.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

fn door() -> Option<ScanDoor> {
    DOOR.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The app's scanner, opened by `MainActivity`.
pub struct CameraScanner {
    app: AndroidApp,
}

impl CameraScanner {
    pub fn new(app: AndroidApp) -> Self {
        Self { app }
    }
}

impl std::fmt::Debug for CameraScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CameraScanner").finish_non_exhaustive()
    }
}

impl CodeScanner for CameraScanner {
    fn open(&self) -> Result<(), String> {
        call_activity(&self.app, |env, activity| {
            env.call_method(activity, jni_str!("openScanner"), jni_sig!("()V"), &[])?;
            Ok(())
        })
        .map_err(|error| format!("the scanner could not be asked to open ({error})"))
    }

    fn answer(&self, answer: &ScanAnswer) {
        let line = answer.line.clone();
        let finish = answer.finish;
        let shown = call_activity(&self.app, |env, activity| {
            let line = env.new_string(&line)?;
            env.call_method(
                activity,
                jni_str!("scanAnswer"),
                jni_sig!("(Ljava/lang/String;Z)V"),
                &[JValue::Object(&line), JValue::Bool(finish)],
            )?;
            Ok(())
        });
        if let Err(error) = shown {
            eprintln!("fennecpace: the scanner's answer could not be shown: {error}");
        }
    }
}

/// Whether the phone has a camera the scanner can use (`MainActivity.hasCamera()`). Asked once,
/// at start; `false` when it cannot be asked.
pub fn available(app: &AndroidApp) -> bool {
    call_activity(app, |env, activity| {
        env.call_method(activity, jni_str!("hasCamera"), jni_sig!("()Z"), &[])?
            .z()
    })
    .unwrap_or_else(|error| {
        eprintln!("fennecpace: whether there is a camera could not be asked: {error}");
        false
    })
}

/// Runs `call` with the activity, on the calling thread (attached to the JVM).
fn call_activity<T>(
    app: &AndroidApp,
    call: impl FnOnce(&mut jni::Env<'_>, &JObject<'_>) -> jni::errors::Result<T>,
) -> jni::errors::Result<T> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `pick::open_picker`: the glue keeps a global reference to the
        // activity until `onDestroy` has been handled, and the controller is shut down before
        // the event loop's thread returns.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        call(env, &activity)
    })
}

/// Called by `CodeScan.nativeScanned(String)` (a static method, on the UI thread) with the
/// text of each QR code the scanner decodes, any text. Never logged.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_CodeScan_nativeScanned<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JObject<'caller>,
    text: JString<'caller>,
) {
    let now = Instant::now();
    let text = env
        .with_env(|env| -> jni::errors::Result<_> { Ok(Some(text.try_to_string(env)?)) })
        .resolve::<jni::errors::LogErrorAndDefault>();
    if let (Some(text), Some(door)) = (text, door()) {
        door.decoded(&text, now);
    }
}

/// Called by `CodeScan.nativeScannerEvent(int)` (a static method, on the UI thread) with what
/// happened to the scanner (`CodeScan.EVENT_*`). An unknown number is dropped.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_CodeScan_nativeScannerEvent<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JObject<'caller>,
    code: jni::sys::jint,
) {
    if let (Some(event), Some(door)) = (ScanEvent::from_code(code), door()) {
        door.report(event);
    }
}
