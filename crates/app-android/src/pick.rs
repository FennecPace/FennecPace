//! "Import data" on Android: the system's document picker as the app's [`ImportPicker`].
//!
//! The bridge, in order:
//!
//! 1. The driver asks for a file ([`ImportPicker::pick`] with a `done` callback). The callback
//!    is parked in [`WAITING`] first, then `MainActivity.pickDataFile()` is called through JNI.
//! 2. The activity opens the picker (`ACTION_OPEN_DOCUMENT`); the user chooses a document or
//!    closes the picker.
//! 3. On the result the activity copies the document into its cache (at most
//!    [`MAX_DOCUMENT_BYTES`]; the same limit is in `MainActivity.kt`) on a thread of its own and
//!    calls one of the three native methods below: picked (path of the copy and the document's
//!    name), failed (name and reason) or cancelled.
//! 4. The native method takes the parked callback and calls it; the callback posts the answer
//!    to the driver's event channel. From there the desktop's path is taken: the copy is read
//!    and checked by `fennecpace::backup::pick::open` (which removes it), and the model shows
//!    the confirmation or the error.
//!
//! Exactly one answer per pick: a pick that finds an older callback still parked answers that
//! one with "cancelled" first. An answer with no callback parked (none asked for) is dropped,
//! and a copy it names is removed.
//!
//! No storage permission is needed: the picker grants read access to the chosen document
//! only. Nothing here reaches a treadmill.

use std::sync::{Mutex, PoisonError};

use fennecpace::backup::pick::{ImportPicker, PickDone, Picked, PickedFile};
use jni::objects::{JObject, JString};
use jni::{EnvUnowned, jni_sig, jni_str};
use slint::android::AndroidApp;

/// Largest document copied and read for an import: 128 MB. An export of 500 one-hour runs (the
/// run bound) is 30 to 60 MB. `MAX_IMPORT_BYTES` in `MainActivity.kt` is the same number.
pub const MAX_DOCUMENT_BYTES: u64 = 128 * 1024 * 1024;

/// The callback of the pick under way.
static WAITING: Mutex<Option<PickDone>> = Mutex::new(None);

/// The system's document picker, opened by `MainActivity`.
pub struct DocumentPicker {
    app: AndroidApp,
}

impl DocumentPicker {
    pub fn new(app: AndroidApp) -> Self {
        Self { app }
    }
}

impl std::fmt::Debug for DocumentPicker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentPicker").finish_non_exhaustive()
    }
}

impl ImportPicker for DocumentPicker {
    fn pick(&self, done: PickDone) {
        let older = WAITING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(done);
        if let Some(older) = older {
            older(Picked::Cancelled);
        }
        if let Err(error) = open_picker(&self.app) {
            answer(Picked::Failed(format!(
                "The file picker could not be opened: {error}"
            )));
        }
    }

    fn max_bytes(&self) -> u64 {
        MAX_DOCUMENT_BYTES
    }

    fn hint(&self) -> String {
        "Pick a FennecPace data file.".to_owned()
    }
}

/// Hands `picked` to the parked callback, if any.
fn answer(picked: Picked) {
    let waiting = WAITING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    match waiting {
        Some(done) => done(picked),
        None => {
            if let Picked::File(file) = picked
                && file.copy
            {
                let _ = std::fs::remove_file(file.path);
            }
        }
    }
}

/// Calls `MainActivity.pickDataFile()`. Runs on the controller thread.
fn open_picker(app: &AndroidApp) -> jni::errors::Result<()> {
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
        env.call_method(&*activity, jni_str!("pickDataFile"), jni_sig!("()V"), &[])?;
        Ok(())
    })
}

/// The Java strings as Rust strings; `None` if one cannot be read (logged).
pub(crate) fn strings<'caller>(
    env: &mut EnvUnowned<'caller>,
    a: &JString<'caller>,
    b: &JString<'caller>,
) -> Option<(String, String)> {
    env.with_env(|env| -> jni::errors::Result<_> {
        Ok(Some((a.try_to_string(env)?, b.try_to_string(env)?)))
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

/// Called by `MainActivity.nativeDataFilePicked(String, String)` with the path of the copy in
/// the app's cache and the document's name.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeDataFilePicked<'caller>(
    mut env: EnvUnowned<'caller>,
    _this: JObject<'caller>,
    path: JString<'caller>,
    name: JString<'caller>,
) {
    answer(match strings(&mut env, &path, &name) {
        Some((path, name)) => Picked::File(PickedFile {
            path: path.into(),
            name,
            copy: true,
        }),
        None => Picked::Failed("The chosen file could not be handed to the app.".to_owned()),
    });
}

/// Called by `MainActivity.nativeDataFileFailed(String, String)` with the document's name
/// (empty if unknown) and why it could not be copied.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeDataFileFailed<'caller>(
    mut env: EnvUnowned<'caller>,
    _this: JObject<'caller>,
    name: JString<'caller>,
    reason: JString<'caller>,
) {
    answer(Picked::Failed(failure(strings(&mut env, &name, &reason))));
}

/// The text for a document that could not be copied: its name (empty if unknown) and why.
pub(crate) fn failure(name_and_reason: Option<(String, String)>) -> String {
    match name_and_reason {
        Some((name, reason)) if name.is_empty() => {
            format!("The file cannot be imported: {reason}")
        }
        Some((name, reason)) => format!("{name} cannot be imported: {reason}"),
        None => "The chosen file cannot be imported.".to_owned(),
    }
}

/// Called by `MainActivity.nativeDataFileCancelled()` when the picker was closed without a
/// choice.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeDataFileCancelled(
    _env: *mut jni::sys::JNIEnv,
    _this: jni::sys::jobject,
) {
    answer(Picked::Cancelled);
}
