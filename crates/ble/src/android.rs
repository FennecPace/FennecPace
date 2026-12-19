//! Android glue: starting btleplug's Java side and the Bluetooth permission state.
//!
//! On Android btleplug talks to the platform through Java classes that ship with the app
//! (`android/app/build.gradle.kts` compiles them from this btleplug version's sources). They
//! have to be loaded once, by [`init`], on a thread that sees the app's classes: the
//! `android_main` thread does. Until that succeeded, and while the user has not granted the
//! Bluetooth permissions, [`crate::adapters`] fails with a message instead of touching
//! btleplug, so the Devices screen shows why there is no scan, and nothing panics.
//!
//! No automatic test covers this module: it needs a device. The app has been tried on very few
//! treadmills.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::error::BleError;

/// The result of [`init`], kept for [`check_ready`].
static STARTED: OnceLock<Result<(), String>> = OnceLock::new();

const PERMISSION_UNKNOWN: u8 = 0;
const PERMISSION_GRANTED: u8 = 1;
const PERMISSION_DENIED: u8 = 2;

/// What the activity last reported about the Bluetooth permissions.
static PERMISSION: AtomicU8 = AtomicU8::new(PERMISSION_UNKNOWN);

/// Loads btleplug's Java classes and creates its adapter. Call once, from the `android_main`
/// thread, before the first scan. Later calls return the first result.
///
/// # Errors
///
/// The reason, also kept and shown on the next scan.
pub fn init() -> Result<(), String> {
    STARTED
        .get_or_init(|| {
            let vm = jni::JavaVM::singleton().map_err(|e| e.to_string())?;
            vm.attach_current_thread(btleplug::platform::init)
                .map_err(|e| e.to_string())
        })
        .clone()
}

/// Records whether the user granted the Bluetooth permissions (called from the activity).
pub fn set_permission(granted: bool) {
    let state = if granted {
        PERMISSION_GRANTED
    } else {
        PERMISSION_DENIED
    };
    PERMISSION.store(state, Ordering::Relaxed);
}

/// Whether btleplug may be used now.
pub(crate) fn check_ready() -> Result<(), BleError> {
    // The Devices screen shows these after "Bluetooth is not available: ", on one line.
    match STARTED.get() {
        Some(Ok(())) => {}
        Some(Err(reason)) => {
            return Err(BleError::Platform(format!("could not start ({reason})")));
        }
        None => return Err(BleError::Platform("not in this build".to_owned())),
    }
    match PERMISSION.load(Ordering::Relaxed) {
        PERMISSION_GRANTED => Ok(()),
        PERMISSION_DENIED => Err(BleError::Platform(
            "allow Nearby devices in the app settings".to_owned(),
        )),
        _ => Err(BleError::Platform(
            "waiting for the Nearby devices permission".to_owned(),
        )),
    }
}
