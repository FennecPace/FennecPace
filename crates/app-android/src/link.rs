//! Transfer links from outside the app (see `fennecpace::transfer`).
//!
//! The phone's camera reads a QR code "Send to another device" shows on another device and the system
//! opens its `fennecpace://data?...` link in this app (the activity's intent filter; an old
//! `fennecpace://receive` link comes the same way and only gets a sentence).
//! The links of a sync server, `fennecpace://sync?...` and `fennecpace://join?...`, take the
//! same way.
//! `MainActivity` hands the link's text here, on the UI thread of the activity: at a cold start
//! that is before the controller exists, so the link waits here until [`attach`] gives it
//! somewhere to go.
//!
//! The link is untrusted text from any app or web page. Nothing here reads it: the app model
//! parses it, and what it does at most is ask the user. It holds the user's data, so it is
//! never logged.

use std::sync::{Mutex, PoisonError};

use fennecpace::LinkOpener;
use fennecpace::open_with::Door;
use jni::EnvUnowned;
use jni::objects::{JObject, JString};

/// The way to the controller once there is one, and a link that came before it.
static DOOR: Mutex<Door<String>> = Mutex::new(Door::new(drop));

/// Links go to `opener` from now on; one that waited goes there at once.
pub fn attach(opener: LinkOpener) {
    DOOR.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .attach(Box::new(move |link| opener.open(&link)));
}

/// The controller is going away: a link that comes now waits for the next one.
pub fn detach() {
    DOOR.lock().unwrap_or_else(PoisonError::into_inner).detach();
}

/// Called by `MainActivity.nativeTransferLink(String)` with the text of a link the system
/// opened in the app (already cut to a sane length there; cut again by the opener).
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeTransferLink<'caller>(
    mut env: EnvUnowned<'caller>,
    _this: JObject<'caller>,
    link: JString<'caller>,
) {
    if let Some(link) = crate::activity::text(&mut env, &link) {
        DOOR.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .arrived(link);
    }
}
