//! Transfer links from outside the app (see `fennecpace::transfer`).
//!
//! The phone's camera reads a QR code "Send to another device" shows on another device and the system
//! opens its `fennecpace://data?...` link in this app (the activity's intent filter; an old
//! `fennecpace://receive` link comes the same way and only gets a sentence).
//! `MainActivity` hands the link's text here, on the UI thread of the activity: at a cold start
//! that is before the controller exists, so the link waits here until [`attach`] gives it
//! somewhere to go.
//!
//! The link is untrusted text from any app or web page. Nothing here reads it: the app model
//! parses it, and what it does at most is ask the user. It holds the user's data, so it is
//! never logged.

use std::sync::{Mutex, PoisonError};

use fennecpace::LinkOpener;
use jni::EnvUnowned;
use jni::objects::{JObject, JString};

/// The way to the controller once there is one, and a link that came before it. One link
/// waits at most: a later one replaces it.
struct Door {
    opener: Option<LinkOpener>,
    waiting: Option<String>,
}

static DOOR: Mutex<Door> = Mutex::new(Door {
    opener: None,
    waiting: None,
});

/// Links go to `opener` from now on; one that waited goes there at once.
pub fn attach(opener: LinkOpener) {
    let mut door = DOOR.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(link) = door.waiting.take() {
        opener.open(&link);
    }
    door.opener = Some(opener);
}

/// The controller is going away: a link that comes now waits for the next one.
pub fn detach() {
    let mut door = DOOR.lock().unwrap_or_else(PoisonError::into_inner);
    door.opener = None;
    door.waiting = None;
}

fn arrived(link: String) {
    let mut door = DOOR.lock().unwrap_or_else(PoisonError::into_inner);
    match &door.opener {
        Some(opener) => opener.open(&link),
        None => door.waiting = Some(link),
    }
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
    let text = env
        .with_env(|env| -> jni::errors::Result<_> { Ok(Some(link.try_to_string(env)?)) })
        .resolve::<jni::errors::LogErrorAndDefault>();
    if let Some(text) = text {
        arrived(text);
    }
}
