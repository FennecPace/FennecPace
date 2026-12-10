//! The Android entry point and the three small links to the activity (`MainActivity.kt`):
//! the Bluetooth permission answer (activity to Rust), whether a run is open (Rust to
//! activity), and a report to share (Rust to activity).
//!
//! A report of "Check my treadmill" is written into the app's own storage (`files/reports/`)
//! and handed to the system share sheet, so the user picks where it goes. The app needs no
//! storage permission for that.
//!
//! Neither link sends anything to a treadmill: belt commands only ever come from the
//! controller's belt controller, exactly as on the desktop.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fennecpace::export::{ReportExporter, write_new};
use fennecpace::{Options, persist, ui};
use jni::objects::{JObject, JValue};
use jni::{jni_sig, jni_str};
use slint::ComponentHandle as _;
use slint::android::AndroidApp;

/// How often the UI thread looks whether a run is open, for the foreground service.
const RUN_POLL: Duration = Duration::from_millis(500);

/// Folder of exported reports inside the app's files directory. The same name is in
/// `res/xml/report_paths.xml`: only this folder can be shared.
const REPORTS: &str = "reports";

/// Reports kept in [`REPORTS`]; older ones are removed at the next export.
const REPORTS_KEPT: usize = 5;

/// Entry point, looked up by name by the activity glue. Returning finishes the activity.
#[allow(
    unsafe_code,
    reason = "the activity glue finds this function by its unmangled name"
)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    if let Err(error) = run(app) {
        eprintln!("fennecpace: {error}");
    }
}

/// Called by `MainActivity.nativeBluetoothPermission(boolean)` with the current answer, at
/// start and after every permission request.
#[allow(
    unsafe_code,
    reason = "the JVM finds this native method by its unmangled name"
)]
#[unsafe(no_mangle)]
extern "system" fn Java_io_fennecpace_app_MainActivity_nativeBluetoothPermission(
    _env: *mut jni::sys::JNIEnv,
    _this: jni::sys::jobject,
    granted: jni::sys::jboolean,
) {
    fennecpace_ble::android::set_permission(granted);
}

fn run(app: AndroidApp) -> Result<(), slint::PlatformError> {
    // On this thread the app's classes are visible, which btleplug's start needs. A failure
    // leaves the simulator usable; the Devices screen shows the reason on the next scan.
    if let Err(reason) = fennecpace_ble::android::init() {
        eprintln!("fennecpace: Bluetooth could not be started: {reason}");
    }
    let settings_path = app
        .internal_data_path()
        .map(|dir| dir.join(persist::FILE_NAME));
    if settings_path.is_none() {
        eprintln!("fennecpace: no internal data directory; settings are not saved");
    }
    slint::android::init(app.clone()).map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let window = ui::AppWindow::new()?;
    window.global::<ui::Theme>().set_compact(true);
    let exporter = ShareExporter {
        app: app.clone(),
        folder: app.internal_data_path().map(|dir| dir.join(REPORTS)),
    };
    let options = Options {
        settings_path,
        features: None,
        exporter: Some(Arc::new(exporter)),
    };
    let controller = fennecpace::attach(&window, options)
        .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let _run_watch = watch_run(&window, app);
    let result = window.run();
    controller.shut_down();
    result
}

/// Tells the activity whenever a run opens or closes. The timer runs on the UI thread and only
/// reads the run mode the controller already shows.
fn watch_run(window: &ui::AppWindow, app: AndroidApp) -> slint::Timer {
    let weak = window.as_weak();
    let reported = Cell::new(None);
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, RUN_POLL, move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let active = window.global::<ui::Run>().get_mode() != ui::RunMode::None;
        if reported.get() == Some(active) {
            return;
        }
        match set_run_active(&app, active) {
            Ok(()) => reported.set(Some(active)),
            Err(error) => {
                eprintln!("fennecpace: could not tell the activity about the run: {error}")
            }
        }
    });
    timer
}

/// Calls `MainActivity.setRunActive(boolean)`.
fn set_run_active(app: &AndroidApp, active: bool) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: the glue keeps a global reference to the activity until `onDestroy` has been
        // handled, and the event loop (where this timer runs) has ended by then.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        env.call_method(
            &*activity,
            jni_str!("setRunActive"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(active)],
        )?;
        Ok(())
    })
}

/// Writes a report into the app's storage and opens the system share sheet for it.
struct ShareExporter {
    app: AndroidApp,
    folder: Option<PathBuf>,
}

impl std::fmt::Debug for ShareExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShareExporter")
            .field("folder", &self.folder)
            .finish_non_exhaustive()
    }
}

impl ReportExporter for ShareExporter {
    fn export(&self, file_name: &str, contents: &str) -> Result<String, String> {
        let folder = self
            .folder
            .as_deref()
            .ok_or("the app has no storage of its own")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        prune(folder, REPORTS_KEPT.saturating_sub(1));
        let path = write_new(folder, file_name, contents).map_err(|e| e.to_string())?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        share_report(&self.app, &path).map_err(|e| format!("could not open sharing: {e}"))?;
        Ok(format!(
            "{name} is ready. Choose in the share sheet where to send or save it."
        ))
    }
}

/// Removes the oldest files of `folder` until at most `keep` are left. A file that cannot be
/// removed stays; the export goes on.
fn prune(folder: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .collect();
    files.sort();
    let excess = files.len().saturating_sub(keep);
    for (_, path) in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Calls `MainActivity.shareReport(String)`. Runs on the controller thread.
fn share_report(app: &AndroidApp, path: &Path) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    let path = path.to_string_lossy().into_owned();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `set_run_active`: the glue keeps a global reference to the activity
        // until `onDestroy` has been handled, and the controller is shut down before the
        // event loop's thread returns.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        let path = env.new_string(&path)?;
        env.call_method(
            &*activity,
            jni_str!("shareReport"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&path)],
        )?;
        Ok(())
    })
}
