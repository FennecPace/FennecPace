//! The Android entry point and the small links to the activity (`MainActivity.kt`): the
//! Bluetooth permission answer (activity to Rust), the state of the run (Rust to activity),
//! a file to share (Rust to activity), whether to keep the screen on (Rust to activity), and
//! the voice cues to say (Rust to activity).
//!
//! A report of "Check my treadmill" is written into the app's own storage (`files/reports/`)
//! and handed to the system share sheet, so the user picks where it goes. The app needs no
//! storage permission for that. The debug info of "Export debug info" (a zip) goes the same
//! way from its own folder below (`files/reports/debug/`), so the two never push each other
//! out.
//!
//! Voice cues go to the activity through `speak` and `stopSpeaking`: it says them with the
//! system's text to speech. Nothing comes back from it. The built-in voice (`voice`) stands in
//! front of that once the user picked and downloaded one.
//!
//! When the activity pauses, text still typed in a workout editor field is committed into the
//! editor's draft (`Workouts.flush-draft`), as Back or a page change would; the draft itself is
//! stored only on Save.
//!
//! Stop with several fingers on the screen: the toolkit follows one finger only, so every
//! touch point passes `fennecpace::stop_touch` first ([`guard_stop`]), which gives a finger
//! that comes down on the Stop button the screen to itself. The backend's way in for that is
//! the one addition of the copy in `vendor/i-slint-backend-android-activity`.
//!
//! The phone's time zone (dates and file names of runs in local time) comes from Java:
//! `java.util.TimeZone` through JNI ([`JavaZone`]).
//!
//! Neither link sends anything to a treadmill: belt commands only ever come from the
//! controller's belt controller, exactly as on the desktop.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use fennecpace::export::{FileKind, ReportExporter, write_new_bytes};
use fennecpace::local_time::{UnixMillis, UtcOffset};
use fennecpace::pin::{Pin, PinStep};
use fennecpace::speech::Speaker;
use fennecpace::stop_touch::{Phase, StopArea, StopTouchFilter, Touch};
use fennecpace::{Options, persist, ui};
use i_slint_backend_android_activity::{TouchPhase, TouchPoint, set_touch_filter};
use jni::objects::{JObject, JValue};
use jni::{jni_sig, jni_str};
use slint::ComponentHandle as _;
use slint::android::AndroidApp;
use slint::android::android_activity::{MainEvent, PollEvent};

/// How often the UI thread looks whether a run is open, for the foreground service.
const RUN_POLL: Duration = Duration::from_millis(500);

/// Folder of exported reports inside the app's files directory. The same name is in
/// `res/xml/report_paths.xml`: only this folder can be shared.
const REPORTS: &str = "reports";

/// Reports kept in [`REPORTS`]; older ones are removed at the next export.
const REPORTS_KEPT: usize = 5;

/// Debug zips kept: each can be tens of megabytes.
const DEBUG_KEPT: usize = 2;

/// Run files (FIT, TCX) kept.
const RUNS_KEPT: usize = 5;

/// Data files kept: one, as each holds every run (tens of megabytes).
const DATA_KEPT: usize = 1;

/// Workout files kept: each is small and sent on at once.
const WORKOUTS_KEPT: usize = 5;

/// What a report of the check is, for the share sheet.
const REPORT_MIME: &str = "application/json";

/// Where an export of `kind` is kept, as a folder below [`REPORTS`] (so that the one
/// provider path shares it; `""`: [`REPORTS`] itself, where reports of the check always were),
/// and how many of them. Each kind has a folder of its own: pruning one kind never removes
/// another's files.
const fn place(kind: FileKind) -> (&'static str, usize) {
    match kind {
        FileKind::CheckReport => ("", REPORTS_KEPT),
        FileKind::DebugInfo => ("debug", DEBUG_KEPT),
        FileKind::Run => ("runs", RUNS_KEPT),
        FileKind::Data => ("data", DATA_KEPT),
        FileKind::Workouts => ("workouts", WORKOUTS_KEPT),
    }
}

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
    // The window, once made: the pause listener commits typed editor text through it.
    let shown: Rc<RefCell<Option<slint::Weak<ui::AppWindow>>>> = Rc::default();
    let on_pause = Rc::clone(&shown);
    slint::android::init_with_event_listener(app.clone(), move |event| {
        if matches!(event, PollEvent::Main(MainEvent::Pause)) {
            flush_typing(&on_pause);
        }
    })
    .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let window = ui::AppWindow::new()?;
    *shown.borrow_mut() = Some(window.as_weak());
    window.global::<ui::Theme>().set_compact(true);
    guard_stop(&window);
    window.global::<ui::Settings>().set_pin_app_supported(true);
    let exporter = ShareExporter {
        app: app.clone(),
        folder: app.internal_data_path().map(|dir| dir.join(REPORTS)),
    };
    let options = Options {
        settings_path,
        features: None,
        exporter: Some(Arc::new(exporter)),
        // The system's document picker (see `pick`).
        import_from: Some(Arc::new(crate::pick::DocumentPicker::new(app.clone()))),
        screen: Some(Arc::new(WindowKeeper { app: app.clone() })),
        speaker: Some(crate::voice::speaker(
            &app,
            Arc::new(TtsSpeaker { app: app.clone() }),
            app.internal_data_path().as_deref(),
        )),
        // The app's own GATT server and advertiser (see `foot_pod`).
        foot_pod: Some(Arc::new(crate::foot_pod::ServerPod::new(app.clone()))),
        // The phone's time zone from Java (see `JavaZone`).
        zone: Some(Arc::new(JavaZone)),
        // "Scan codes": the app's own camera scanner, only where there is a camera (see
        // `scan`).
        scanner: crate::scan::available(&app).then(|| {
            Arc::new(crate::scan::CameraScanner::new(app.clone()))
                as Arc<dyn fennecpace::transfer::scan::CodeScanner>
        }),
    };
    // Updates: the APK goes to the system installer (see `update`).
    let installer = crate::update::ApkInstaller::new(app.clone());
    let controller = fennecpace::attach_with_updates(&window, options, Some(Arc::new(installer)))
        .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    // Transfer links the system opens in the app (see `link`), one that started the app too.
    crate::link::attach(controller.link_opener());
    // Codes the app's own scanner decodes, and what it reports (see `scan`).
    crate::scan::attach(controller.scan_door());
    // Workout files handed to the app from outside (see `opened`), one that started it too.
    crate::opened::attach(controller.workout_file_opener());
    // About, "Licences": the notice the APK carries (the built-in text where it cannot be read).
    if let Some(notice) = notice_asset(&app) {
        fennecpace::licences::show(&window, &notice);
    }
    // ... and its list of every licence text, which "Share" hands to the share sheet.
    let licences_app = app.clone();
    fennecpace::third_party::set_opener(
        &window,
        "Share",
        "Every licence text: THIRD-PARTY-LICENSES.txt. Share sends it to an app that shows text.",
        move || share_licences(&licences_app),
    );
    // Pause and Stop in the run notification and the small window (see `run_buttons`).
    crate::run_buttons::attach(controller.run_buttons(), window.as_weak());
    let _run_watch = watch_run(&window, app);
    let result = window.run();
    crate::link::detach();
    crate::scan::detach();
    crate::opened::detach();
    crate::run_buttons::detach();
    // The activity is being destroyed, for example swiped out of the list of recent apps. Its
    // `onDestroy` waits for this thread, so an open run is stopped first, as Stop would.
    controller.stop_belt_and_shut_down();
    crate::voice::close();
    result
}

/// Stop with several fingers on the screen (see `fennecpace::stop_touch`): from here on
/// every touch point passes the filter before the toolkit sees it, and the Stop button tells
/// the filter where it is. Both run on this thread, the UI thread.
///
/// While no Stop button has told its place, and with one finger on the screen, the filter
/// passes everything on unchanged.
fn guard_stop(window: &ui::AppWindow) {
    let filter = Rc::new(RefCell::new(StopTouchFilter::default()));
    let placed = Rc::clone(&filter);
    window
        .global::<ui::StopTouch>()
        .on_area(move |x, y, width, height, slack| {
            placed.borrow_mut().set_area(Some(StopArea {
                x,
                y,
                width,
                height,
                slack,
            }));
        });
    set_touch_filter(Some(Box::new(move |point: TouchPoint| {
        let touch = Touch {
            id: point.id,
            x: point.x,
            y: point.y,
            phase: match point.phase {
                TouchPhase::Started => Phase::Down,
                TouchPhase::Moved => Phase::Move,
                TouchPhase::Ended => Phase::Up,
                TouchPhase::Cancelled => Phase::Cancel,
            },
        };
        filter
            .borrow_mut()
            .feed(touch)
            .into_iter()
            .map(|touch| TouchPoint {
                id: touch.id,
                x: touch.x,
                y: touch.y,
                phase: match touch.phase {
                    Phase::Down => TouchPhase::Started,
                    Phase::Move => TouchPhase::Moved,
                    Phase::Up => TouchPhase::Ended,
                    Phase::Cancel => TouchPhase::Cancelled,
                },
            })
            .collect()
    })));
}

/// The licence notice among the APK's assets (`licenses/voice-NOTICE.txt`, built from
/// `packaging/voice/NOTICE.txt` with the runtime's licence); `None` when it cannot be read.
fn notice_asset(app: &AndroidApp) -> Option<String> {
    use std::io::Read as _;
    let mut asset = app.asset_manager().open(c"licenses/voice-NOTICE.txt")?;
    let mut text = String::new();
    asset.read_to_string(&mut text).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

/// Copies the APK's `licenses/THIRD-PARTY-LICENSES.txt` into the shared folder
/// (`files/reports/licences/`, replacing the copy before) and opens the share sheet for it.
fn share_licences(app: &AndroidApp) -> Result<(), String> {
    use std::io::Read as _;
    let name = fennecpace::third_party::FILE_NAME;
    let mut asset = app
        .asset_manager()
        .open(c"licenses/THIRD-PARTY-LICENSES.txt")
        .ok_or("The app carries no list of licence texts.")?;
    let mut text = Vec::new();
    asset
        .read_to_end(&mut text)
        .map_err(|e| format!("Could not read the licence texts: {e}"))?;
    let folder = app
        .internal_data_path()
        .ok_or("The app has no storage of its own.")?
        .join(REPORTS)
        .join("licences");
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("Could not copy the licence texts: {e}"))?;
    let path = folder.join(name);
    std::fs::write(&path, text).map_err(|e| format!("Could not copy the licence texts: {e}"))?;
    share_file(app, &path, "text/plain", "licences")
        .map_err(|e| format!("Could not open sharing: {e}"))
}

/// The activity pauses: text still typed in a workout editor field goes into the draft. The
/// listener runs on the UI thread, where the window lives.
fn flush_typing(shown: &RefCell<Option<slint::Weak<ui::AppWindow>>>) {
    let window = shown.borrow().as_ref().and_then(slint::Weak::upgrade);
    if let Some(window) = window {
        window.global::<ui::Workouts>().invoke_flush_draft();
    }
}

/// The state of the run, as `RunService.kt` knows it (`RunState`).
fn run_state(run: &ui::Run<'_>) -> i32 {
    if run.get_mode() == ui::RunMode::None {
        // The summary still counts as an open run; there is no belt to stop.
        i32::from(run.get_finished().visible)
    } else if run.get_stopping() {
        4
    } else if run.get_phase() == ui::RunPhase::Paused {
        3
    } else if run.get_phase() == ui::RunPhase::WaitingForBelt {
        5
    } else {
        2
    }
}

/// Tells the activity whenever the state of the run changes. A run counts as open until its summary
/// is left with Finish or Discard, so the foreground service covers the whole of it. The timer
/// runs on the UI thread and only reads what the controller already shows.
fn watch_run(window: &ui::AppWindow, app: AndroidApp) -> slint::Timer {
    let weak = window.as_weak();
    let reported = Cell::new(None);
    let pin = RefCell::new(Pin::default());
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, RUN_POLL, move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let run = window.global::<ui::Run>();
        let state = run_state(&run);
        let setting = window.global::<ui::Settings>().get_pin_app();
        let step = pin.borrow_mut().step(setting, state >= 2, state == 5);
        if let Some(step) = step
            && let Err(error) = set_pinned(&app, step == PinStep::Ask)
        {
            eprintln!("fennecpace: could not pin or unpin the app: {error}");
        }
        if reported.get() == Some(state) {
            return;
        }
        match set_run_state(&app, state) {
            Ok(()) => reported.set(Some(state)),
            Err(error) => {
                eprintln!("fennecpace: could not tell the activity about the run: {error}")
            }
        }
    });
    timer
}

/// Calls `MainActivity.setRunState(int)`.
fn set_run_state(app: &AndroidApp, state: i32) -> jni::errors::Result<()> {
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
            jni_str!("setRunState"),
            jni_sig!("(I)V"),
            &[JValue::Int(state)],
        )?;
        Ok(())
    })
}

/// Calls `MainActivity.setPinned(boolean)`.
fn set_pinned(app: &AndroidApp, on: bool) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `set_run_state`, called from the same timer.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        env.call_method(
            &*activity,
            jni_str!("setPinned"),
            jni_sig!("(Z)V"),
            &[JValue::Bool(on)],
        )?;
        Ok(())
    })
}

/// Writes a report or the debug info into the app's storage and opens the system share sheet
/// for it.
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
        self.export_bytes(file_name, contents.as_bytes(), REPORT_MIME)
    }

    fn export_bytes(&self, file_name: &str, contents: &[u8], mime: &str) -> Result<String, String> {
        let reports = self
            .folder
            .as_deref()
            .ok_or("the app has no storage of its own")?;
        // The kind decides the folder, never the MIME type: a run's TCX and a report are both
        // text, a run's FIT and the debug zip both binary.
        let kind = FileKind::of(file_name)
            .ok_or_else(|| format!("{file_name} is not a file this app exports"))?;
        let (below, kept) = place(kind);
        let folder = if below.is_empty() {
            reports.to_path_buf()
        } else {
            reports.join(below)
        };
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        prune(&folder, kept.saturating_sub(1));
        let path = write_new_bytes(&folder, file_name, contents).map_err(|e| e.to_string())?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        share_file(&self.app, &path, mime, kind.key())
            .map_err(|e| format!("could not open sharing: {e}"))?;
        Ok(format!(
            "{name} is ready. Choose in the share sheet where to send or save it."
        ))
    }
}

/// Removes the oldest files of `folder` until at most `keep` are left. Folders inside it are
/// not counted and not touched. A file that cannot be removed stays; the export goes on.
fn prune(folder: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            Some((metadata.modified().ok()?, entry.path()))
        })
        .collect();
    files.sort();
    let excess = files.len().saturating_sub(keep);
    for (_, path) in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Calls `MainActivity.shareFile(String, String, String)` with the file, its MIME type and its
/// kind's key (for the share sheet's title: a [`FileKind`] key, or `licences`). Runs on the
/// controller thread (a report of the check, a run file), on the debug export's own thread, or
/// on the UI thread (the licence texts).
fn share_file(app: &AndroidApp, path: &Path, mime: &str, kind: &str) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    let path = path.to_string_lossy().into_owned();
    let mime = mime.to_owned();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `set_run_state`: the glue keeps a global reference to the activity
        // until `onDestroy` has been handled, and the controller is shut down before the
        // event loop's thread returns.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        let path = env.new_string(&path)?;
        let mime = env.new_string(&mime)?;
        let kind = env.new_string(kind)?;
        env.call_method(
            &*activity,
            jni_str!("shareFile"),
            jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"),
            &[
                JValue::Object(&path),
                JValue::Object(&mime),
                JValue::Object(&kind),
            ],
        )?;
        Ok(())
    })
}

/// Keeps the display on during a run through the activity window's `FLAG_KEEP_SCREEN_ON`
/// (`MainActivity.setKeepScreenOn`, which sets it on the activity's UI thread). Called on the
/// screen keeper's own thread.
struct WindowKeeper {
    app: AndroidApp,
}

impl std::fmt::Debug for WindowKeeper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowKeeper").finish_non_exhaustive()
    }
}

impl fennecpace::screen::ScreenKeeper for WindowKeeper {
    fn keep_on(&self, on: bool) -> Result<(), String> {
        let activity = self.app.activity_as_ptr().cast::<jni::sys::_jobject>();
        jni::JavaVM::singleton()
            .and_then(|vm| {
                vm.attach_current_thread(|env| {
                    // SAFETY: as in `set_run_state`: the glue keeps a global reference to the
                    // activity until `onDestroy` has been handled, and the controller (whose
                    // views drive this keeper) is shut down before the event loop's thread
                    // returns.
                    #[allow(
                        unsafe_code,
                        reason = "the activity is only available as a raw reference"
                    )]
                    let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
                    env.call_method(
                        &*activity,
                        jni_str!("setKeepScreenOn"),
                        jni_sig!("(Z)V"),
                        &[JValue::Bool(on)],
                    )?;
                    Ok(())
                })
            })
            .map_err(|e| e.to_string())
    }
}
/// Says voice cues with the system's text to speech, through `MainActivity.speak(String)` and
/// `MainActivity.stopSpeaking()`. The activity starts the engine on the first sentence (only
/// sent while voice cues are on) and returns at once. Output only: a missing engine just stays
/// silent, and nothing is reported back.
struct TtsSpeaker {
    app: AndroidApp,
}

impl std::fmt::Debug for TtsSpeaker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TtsSpeaker").finish_non_exhaustive()
    }
}

impl Speaker for TtsSpeaker {
    fn available(&self) -> bool {
        true
    }

    fn speak(&self, text: &str) -> Result<(), String> {
        speak(&self.app, text).map_err(|e| e.to_string())
    }

    fn stop(&self) -> Result<(), String> {
        stop_speaking(&self.app).map_err(|e| e.to_string())
    }
}

/// Calls `MainActivity.speak(String)`. Runs on the controller thread.
fn speak(app: &AndroidApp, text: &str) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `share_file`: the glue keeps a global reference to the activity until
        // `onDestroy` has been handled, and the controller is shut down before then.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        let text = env.new_string(text)?;
        env.call_method(
            &*activity,
            jni_str!("speak"),
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&text)],
        )?;
        Ok(())
    })
}

/// Calls `MainActivity.stopSpeaking()`. Runs on the controller thread.
fn stop_speaking(app: &AndroidApp) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `speak`.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        env.call_method(&*activity, jni_str!("stopSpeaking"), jni_sig!("()V"), &[])?;
        Ok(())
    })
}

/// The offset of local time from the phone's time zone: `java.util.TimeZone.getDefault()`
/// and its `getOffset(long)`, the offset in force at that instant, daylight saving included.
/// Asked on the controller's thread (attached to the VM once, then cheap), about once a
/// second and once per stored run at start. Java keeps the default zone up to date when the
/// user changes it. Any failure is an unknown offset: the app then shows UTC, marked.
#[derive(Debug)]
struct JavaZone;

impl fennecpace::local_time::Zone for JavaZone {
    fn offset_at(&self, at: UnixMillis) -> Option<UtcOffset> {
        let ms = i64::try_from(at.0).ok()?;
        let offset_ms = java_offset_ms(ms).ok()?;
        UtcOffset::from_seconds(offset_ms / 1000)
    }
}

/// `TimeZone.getDefault().getOffset(ms)`: milliseconds to add to UTC for local time.
fn java_offset_ms(ms: i64) -> jni::errors::Result<i32> {
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        let zone = env
            .call_static_method(
                jni_str!("java/util/TimeZone"),
                jni_str!("getDefault"),
                jni_sig!("()Ljava/util/TimeZone;"),
                &[],
            )?
            .l()?;
        env.call_method(
            &zone,
            jni_str!("getOffset"),
            jni_sig!("(J)I"),
            &[JValue::Long(ms)],
        )?
        .i()
    })
}
