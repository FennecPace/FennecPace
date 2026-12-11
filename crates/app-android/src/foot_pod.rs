//! "Send speed to a watch" on Android: the app's own GATT server and advertiser
//! (`FootPodServer.kt`) as the app's [`FootPodLink`].
//!
//! The bridge, in order:
//!
//! 1. The driver starts the pod ([`FootPodLink::start`] with a `report` callback). The callback
//!    is kept in [`REPORT`], then `MainActivity.footPodStart()` is called through JNI.
//! 2. The activity asks for the Bluetooth permissions the pod needs (Android 12+: "Nearby
//!    devices", advertise and connect) if they are missing, then hands over to
//!    `FootPodServer`, which opens the GATT server, adds the services and advertises.
//! 3. Every state `FootPodServer` reaches comes back through `nativeFootPodState(int, String)`
//!    below, on any thread; the callback posts it to the driver's event channel. Diagnostics
//!    notes for the session log (connections, requests, advertising; never a device's name or
//!    address) come the same way through `nativeFootPodNote(String)`, a hint for the user (a
//!    paired device is linked but makes no request) through `nativeFootPodHint(int)`.
//! 4. Measurements go to `MainActivity.footPodSend(byte[])`, a stop to `footPodStop()`.
//!
//! Data out only: the state code with a reason, the notes and the hint code are all that ever
//! come back. Watch writes (the
//! client configuration descriptors and the SC Control Point) are answered in Kotlin and stay
//! there.

use std::sync::{Mutex, PoisonError};

use fennecpace::foot_pod::{FootPodLink, PodHint, PodReport, PodSignal, PodState};
use jni::objects::{JObject, JString, JValue};
use jni::{EnvUnowned, jni_sig, jni_str};
use slint::android::AndroidApp;

/// Where the states and notes of the running pod go.
static REPORT: Mutex<Option<PodReport>> = Mutex::new(None);

/// State codes of `FootPodServer.kt` (its `STATE_*` constants).
const STATE_OFF: i32 = 0;
const STATE_ADVERTISING: i32 = 1;
const STATE_CONNECTED: i32 = 2;
const STATE_SUBSCRIBED: i32 = 3;
const STATE_PERMISSION_REFUSED: i32 = 4;
const STATE_UNAVAILABLE: i32 = 5;
const STATE_FAILED: i32 = 6;

/// Hint codes of `FootPodServer.kt` (its `HINT_*` constants).
const HINT_NONE: i32 = 0;
const HINT_PAIRED_IDLE: i32 = 1;

/// The hint for a code from `FootPodServer.kt`: `None` clears it. An unknown code is no
/// signal at all.
fn hint(code: i32) -> Option<Option<PodHint>> {
    match code {
        HINT_NONE => Some(None),
        HINT_PAIRED_IDLE => Some(Some(PodHint::PairedLinkIdle)),
        _ => None,
    }
}

/// The state for a code from `FootPodServer.kt` and its reason.
fn state(code: i32, reason: String) -> PodState {
    match code {
        STATE_OFF => PodState::Off,
        STATE_ADVERTISING => PodState::Advertising,
        STATE_CONNECTED => PodState::Connected,
        STATE_SUBSCRIBED => PodState::Subscribed,
        STATE_PERMISSION_REFUSED => PodState::PermissionRefused,
        STATE_UNAVAILABLE => PodState::Unavailable(reason),
        STATE_FAILED => PodState::Failed(reason),
        other => PodState::Failed(format!("unknown state {other}")),
    }
}

/// The phone as a foot pod, through `MainActivity`.
pub struct ServerPod {
    app: AndroidApp,
}

impl ServerPod {
    pub fn new(app: AndroidApp) -> Self {
        Self { app }
    }
}

impl std::fmt::Debug for ServerPod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerPod").finish_non_exhaustive()
    }
}

impl FootPodLink for ServerPod {
    fn available(&self) -> bool {
        // Whether this phone can advertise is only known once Bluetooth is on: the pod reports
        // "not available" with the reason then.
        true
    }

    fn start(&self, report: PodReport) -> Result<(), String> {
        *REPORT.lock().unwrap_or_else(PoisonError::into_inner) = Some(report);
        call(&self.app, Call::Start).map_err(|e| e.to_string())
    }

    fn stop(&self) -> Result<(), String> {
        call(&self.app, Call::Stop).map_err(|e| e.to_string())
    }

    fn send(&self, measurement: &[u8]) -> Result<(), String> {
        call(&self.app, Call::Send(measurement)).map_err(|e| e.to_string())
    }
}

/// A call into `MainActivity`.
enum Call<'a> {
    Start,
    Stop,
    Send(&'a [u8]),
}

/// Calls `MainActivity.footPodStart()`, `footPodStop()` or `footPodSend(byte[])`. Runs on the
/// controller thread.
fn call(app: &AndroidApp, what: Call<'_>) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `share_file`: the glue keeps a global reference to the activity until
        // `onDestroy` has been handled, and the controller is shut down before the event
        // loop's thread returns.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        match what {
            Call::Start => {
                env.call_method(&*activity, jni_str!("footPodStart"), jni_sig!("()V"), &[])?;
            }
            Call::Stop => {
                env.call_method(&*activity, jni_str!("footPodStop"), jni_sig!("()V"), &[])?;
            }
            Call::Send(measurement) => {
                let bytes = env.byte_array_from_slice(measurement)?;
                env.call_method(
                    &*activity,
                    jni_str!("footPodSend"),
                    jni_sig!("([B)V"),
                    &[JValue::Object(&bytes)],
                )?;
            }
        }
        Ok(())
    })
}

/// Called by `FootPodServer.nativeFootPodState(int, String)` (a static method) with every state
/// the pod reaches and, for "not available" and "failed", the reason. Never a device's name or
/// address.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_FootPodServer_nativeFootPodState<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JObject<'caller>,
    code: jni::sys::jint,
    reason: JString<'caller>,
) {
    let reason = env
        .with_env(|env| -> jni::errors::Result<_> { reason.try_to_string(env) })
        .resolve::<jni::errors::LogErrorAndDefault>();
    let report = REPORT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(report) = report {
        report(PodSignal::State(state(code, reason)));
    }
}

/// Called by `FootPodServer.nativeFootPodNote(String)` (a static method) with a diagnostics note
/// for the session log. Changes no state; the model rate-limits the notes and scrubs them.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_FootPodServer_nativeFootPodNote<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JObject<'caller>,
    note: JString<'caller>,
) {
    let note = env
        .with_env(|env| -> jni::errors::Result<_> { note.try_to_string(env) })
        .resolve::<jni::errors::LogErrorAndDefault>();
    if note.is_empty() {
        return;
    }
    let report = REPORT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(report) = report {
        report(PodSignal::Note(note));
    }
}

/// Called by `FootPodServer.nativeFootPodHint(int)` (a static method) when it suspects a device
/// paired with this phone is in the way (code 1) or no longer (code 0). Changes no state.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_FootPodServer_nativeFootPodHint<'caller>(
    _env: EnvUnowned<'caller>,
    _class: JObject<'caller>,
    code: jni::sys::jint,
) {
    let Some(hint) = hint(code) else {
        return;
    };
    let report = REPORT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(report) = report {
        report(PodSignal::Hint(hint));
    }
}
