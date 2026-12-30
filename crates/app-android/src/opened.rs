//! Workout files handed to the app from outside: "Open with" or "Share" on a `*.fpworkouts`
//! file in another app (see `fennecpace::open_with`).
//!
//! `MainActivity` gets the document's `content://` address from the system (`ACTION_VIEW` or
//! `ACTION_SEND`), copies the document into `cache/opened/` on a thread of its own with the
//! picker's size limit (`pick::MAX_DOCUMENT_BYTES`) and calls one of the two native methods
//! below. At a cold start that is before the controller exists: the file waits in [`DOOR`]
//! until [`attach`]. From there it takes the picker's way: the model decides whether it may
//! be offered now, the driver reads and checks it and removes the copy, and the import sheet
//! asks the user.
//!
//! A run file (`*.fprun`, `fennecpace::run_file`) comes the same way and is told apart by its
//! name in the model.
//!
//! A `*.zwo` workout file (`fennecpace::zwo`) and a `*.gpx` file (`fennecpace::gpx`) do too.
//!
//! A document whose name ends in none of `.fpworkouts`, `.zwo`, `.gpx` and `.fprun` is not copied: the
//! activity hands over its name with an empty path, and the model says it is not a workout file. Nothing here
//! reads the file or trusts its name. Nothing here reaches a treadmill.

use std::sync::{Mutex, PoisonError};

use fennecpace::backup::pick::{Picked, PickedFile};
use fennecpace::open_with::{Door, WorkoutFileOpener, discard};
use jni::EnvUnowned;
use jni::objects::{JObject, JString};

static DOOR: Mutex<Door<Picked>> = Mutex::new(Door::new(discard));

/// Files go to `opener` from now on; one that waited goes there at once.
pub fn attach(opener: WorkoutFileOpener) {
    DOOR.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .attach(Box::new(move |picked| opener.open(picked)));
}

/// The controller is going away: a waiting file is let go; one that comes now waits.
pub fn detach() {
    DOOR.lock().unwrap_or_else(PoisonError::into_inner).detach();
}

fn arrived(picked: Picked) {
    DOOR.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .arrived(picked);
}

/// Called by `MainActivity.nativeWorkoutFileOpened(String, String)` with the path of the copy
/// in the app's cache (empty: not copied, the name is not a workout file's) and the
/// document's name.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeWorkoutFileOpened<'caller>(
    mut env: EnvUnowned<'caller>,
    _this: JObject<'caller>,
    path: JString<'caller>,
    name: JString<'caller>,
) {
    arrived(match crate::pick::strings(&mut env, &path, &name) {
        Some((path, name)) => Picked::File(PickedFile {
            copy: !path.is_empty(),
            path: path.into(),
            name,
        }),
        None => Picked::Failed("The file could not be handed to the app.".to_owned()),
    });
}

/// Called by `MainActivity.nativeWorkoutFileOpenFailed(String, String)` with the document's
/// name (empty if unknown) and why it could not be copied.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeWorkoutFileOpenFailed<'caller>(
    mut env: EnvUnowned<'caller>,
    _this: JObject<'caller>,
    name: JString<'caller>,
    reason: JString<'caller>,
) {
    arrived(Picked::Failed(crate::pick::failure(crate::pick::strings(
        &mut env, &name, &reason,
    ))));
}
