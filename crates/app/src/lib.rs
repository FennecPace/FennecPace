//! FennecPace application: Slint UI for Android, Linux and Windows.
//!
//! The binary in `src/main.rs` only calls [`run`]. The UI lives in `ui/` and is compiled by
//! `build.rs` from the entry file named in `slint-project.json`.
//!
//! # UI layout (`ui/`)
//!
//! - `app-window.slint`: entry point. Exports `AppWindow`, the host globals and their types.
//!   `AppRoot` inside it is the only place that reads the globals; it passes values to the
//!   screens and forwards their callbacks.
//! - `globals.slint`: the host interface. `Connection` (scan, devices, capabilities, control),
//!   `Run` (measured values, accepted targets, quick buttons, laps, live chart, workout
//!   progress, run intents), `Notices` (start confirmation, console override, link lost,
//!   reconnect confirmation, failed command, informational toasts), `Workouts` (list, editor,
//!   shorthand paste), `History`, `Settings` (including density, ramp rate and the experimental
//!   feature list), `SimConsole` (the simulated treadmill's console panel) and `Nav`. The file
//!   header lists the rules for the controller.
//! - `types.slint`: structs and enums of the interface, with the unit rule: speed in
//!   0.01 km/h, incline in 0.1 %, distances in metres, durations in seconds, lap times in ms.
//! - `format.slint`: formats those integers for display (km or mi, pace, lap times).
//! - `theme/`: design tokens as Slint globals. `palette.slint` holds raw colour values
//!   (primitive layer), `tokens.slint` maps them to meanings and holds spacing, radii, type
//!   sizes, touch targets and timings (semantic layer). Components read only the semantic layer.
//! - `components/`: reusable building blocks (buttons, hold-to-stop, quick buttons, panels,
//!   banners, sheets, icons).
//! - `screens/`: Devices, Workouts, History, Settings (each adapts to the phone layout), the
//!   run screen (free run and workout, desktop and phone layouts, safety sheets), the desktop
//!   sidebar and the phone bottom bar.
//! - `previews/`: preview-only files for the Slint previewer, one per screen and state. They
//!   are not compiled into the app.
//!
//! # Safety
//!
//! The UI never sends belt commands itself and never clamps, snaps or ramps a value. It emits
//! requests through the `Run` and `Notices` callbacks; the core clamps targets to the machine
//! range and user caps (safety rule 2, `fennecpace_core::safety`). Hold-to-stop timing lives in the UI
//! (`components/hold-stop-button.slint`) so a busy host cannot shorten it.
//!
//! Closing the window during a run asks first, then ends the run as Stop would and closes only
//! after the stop sequence (see [`model`], "Closing the window"). A kill by the operating
//! system cannot be intercepted.

//!
//! # Controller (`src/`)
//!
//! - [`model`]: the app model. Slint- and time-independent: inputs in, commands and a plain
//!   view out. Owns the belt controller, the workout engine, the run recorder and chart, the
//!   settings, the workout list and editor, and the toasts. `model/workouts.rs` (list, names,
//!   delete with undo, paste), `model/editor.rs` (edits and editor rows), `model/fields.rs`
//!   (editor text in display units), `model/toasts.rs`, `model/chart.rs`, `model/present.rs`
//!   (builds the view), `model/view.rs` (the view types), `model/text.rs` (notice wording).
//! - `driver`: a background thread with a tokio runtime that performs the model's commands
//!   (GATT through the link task, Bluetooth scan and connect, the simulator), ticks time every
//!   100 ms and pushes each new view to the UI thread.
//! - `bind`: copies the view into the globals and turns callbacks into intents.
//! - [`persist`]: the settings file and, next to it, the saved workouts (`workouts.json`).
//!   [`simulator`]: the simulated treadmill device.
//! - [`export`]: where an exported file goes (on the desktop where the user says in the system's
//!   "Save as" dialog; the Android crate brings its own).
//! - `file_dialog`: the system's own "Open" and "Save as" dialogs on Linux and Windows.
//! - `camera`: the computer's cameras on Linux (Video4Linux2) and Windows (Media Foundation),
//!   for "Scan codes" there (`transfer::webcam`, its sheet `screens/camera-scan.slint`).
//! - `handoff`: a workout file opened on the desktop (`fennecpace <path>`, a double click):
//!   its path from the command line, and to the running instance instead of a second window.
//! - [`runlog`]: the session log (feature `run-log`): the driver's tap, the writer thread and
//!   the debug export. It only observes.
//! - [`run_export`]: a stored run as a FIT or TCX file, through the same exporter.
//! - [`backup`]: the user's data (settings, workouts, devices, runs) as one file, and its
//!   import.
//! - [`sound`]: the cue sounds: tone synthesis (always built) and the audio output (cargo
//!   feature `sound`; without it a silent player).
//! - [`speech`]: where voice cues are said (feature `voice-cues`): the platform's
//!   [`speech::Speaker`]; on the desktop the built-in voice (cargo feature `voice`, when its
//!   files are installed) with a speech program (Linux) or SAPI (Windows) behind it.
//! - [`stop_touch`]: Stop on a touch screen with several fingers on it: which of them the UI
//!   toolkit hears of. Plain logic; the Android app feeds it.
//! - [`foot_pod`]: where the foot pod runs (feature `foot-pod`, "Send speed to a watch"):
//!   the platform's [`foot_pod::FootPodLink`]: BlueZ on Linux, WinRT on Windows.
//! - [`voices`]: the voices downloaded on demand (Settings, "Voice"): download, checks,
//!   removal.
//! - [`licences`]: the licence notice shown in Settings, About, "Licences".
//! - [`third_party`]: the third-party libraries listed there, and the file with every licence
//!   text.
//! - [`update`]: the update checker's I/O (release feed, download, install); the platform's
//!   [`update::Installer`]. Its logic is the crate `fennecpace-update`.

// Generated code from `build.rs`, public so tests can build the window. The generator emits
// `todo!` in code paths for Rust-implemented components, which this UI does not use.
#[allow(
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    reason = "generated by slint-build"
)]
pub mod ui {
    slint::include_modules!();
}

#[cfg(target_os = "linux")]
pub mod appimage;
mod background;
pub mod backup;
mod bind;
#[cfg(any(windows, target_os = "linux"))]
pub mod camera;
#[cfg(target_os = "linux")]
pub mod desktop_entry;
mod driver;
pub mod export;
pub mod ext;
#[cfg(any(windows, target_os = "linux"))]
pub mod file_dialog;
mod first_error;
pub mod foot_pod;
pub mod gpx;
#[cfg(any(windows, target_os = "linux"))]
pub mod handoff;
pub mod ids;
pub mod licences;
pub mod local_time;
pub mod map_tiles;
pub mod model;
pub mod open_with;
pub mod persist;
pub mod pin;
pub mod privacy;
#[cfg(target_os = "linux")]
mod programs;
pub mod run_export;
pub mod run_file;
pub mod runlog;
pub mod screen;
mod search;
pub mod simulator;
pub mod sound;
pub mod speech;
pub mod stop_touch;
pub mod sync;
#[cfg(test)]
mod test_dir;
#[cfg(test)]
mod test_route;
#[cfg(test)]
mod test_server;
pub mod third_party;
pub mod transfer;
pub mod update;
pub mod voices;
pub mod workout_file;
pub mod zwo;

use std::thread::JoinHandle;

use slint::ComponentHandle;
use tokio::sync::mpsc::UnboundedSender;

use crate::driver::Message;
use crate::model::{App, UiIntent};
use crate::persist::{Loaded, Store};

/// The controller attached to a window: the driver thread and the channel to it.
#[derive(Debug)]
pub struct Controller {
    messages: UnboundedSender<Message>,
    thread: Option<JoinHandle<()>>,
    /// Closed (with its camera) before the driver stops.
    scanner: Option<std::sync::Arc<dyn transfer::scan::CodeScanner>>,
}

impl Controller {
    /// Stops the driver and waits for it. The link to a treadmill is closed; the belt keeps
    /// whatever the console says. During a run the window does not get here before the run
    /// was ended: see the close handling in [`attach`].
    pub fn shut_down(mut self) {
        self.stop();
    }

    /// For a platform that ends the app without asking (a phone): stops the belt first if a
    /// run is open, as the Stop button does, saves the run, then shuts down. Blocks until that
    /// is done, at most [`model::LEAVE_WAIT`] plus the normal shutdown. With no run open it is
    /// [`shut_down`](Self::shut_down).
    pub fn stop_belt_and_shut_down(mut self) {
        let _ = self.messages.send(Message::Leave);
        self.join();
    }

    fn stop(&mut self) {
        let _ = self.messages.send(Message::Quit);
        self.join();
    }

    fn join(&mut self) {
        // An open scanner closes its camera first, and its last note still reaches the log.
        if let Some(scanner) = self.scanner.take() {
            scanner.shutdown();
        }
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("fennecpace: the controller thread panicked");
        }
    }
}

/// The run buttons outside the app's own window (the phone's run notification and its small
/// picture-in-picture window), from any thread. They are the Pause and Stop of the run screen
/// and take the same way: the belt controller decides what is sent. There is no button that
/// sets the belt moving.
#[derive(Debug, Clone)]
pub struct RunButtons {
    messages: UnboundedSender<Message>,
}

impl RunButtons {
    /// As Pause on the run screen.
    pub fn pause(&self) {
        let _ = self.messages.send(Message::Ui(UiIntent::Pause));
    }

    /// As a completed hold of Stop on the run screen.
    pub fn stop(&self) {
        let _ = self.messages.send(Message::Ui(UiIntent::Stop));
    }
}

impl Controller {
    /// The way in for the run buttons outside the window.
    #[must_use]
    pub fn run_buttons(&self) -> RunButtons {
        RunButtons {
            messages: self.messages.clone(),
        }
    }
}

/// Hands a transfer link that reached the app from outside (the phone's system opened it) to
/// the controller, from any thread. The link is only ever a question to the user: see
/// [`model::transfer`].
#[derive(Debug, Clone)]
pub struct LinkOpener {
    messages: UnboundedSender<Message>,
}

impl LinkOpener {
    /// Hands `link` over. Text longer than a link can be is cut (and then refused as no link).
    pub fn open(&self, link: &str) {
        // Fails only once the controller is gone; then there is nobody to ask.
        let _ = self
            .messages
            .send(Message::Ui(UiIntent::OpenLink(cut_link(link))));
    }
}

/// `link` cut to one byte more than a link can have, at a character boundary: what is longer
/// is refused as no link all the same, and is never held in full.
fn cut_link(link: &str) -> transfer::link::LinkText {
    let end = link
        .char_indices()
        .map(|(at, c)| at + c.len_utf8())
        .take_while(|&end| end <= transfer::link::MAX_LINK_BYTES + 1)
        .last()
        .unwrap_or(0);
    transfer::link::LinkText::new(&link[..end])
}

/// Hands what the platform's camera scanner decodes and reports to the controller, from any
/// thread (see [`transfer::scan`]). Only texts with the app's link scheme go on, and the code
/// still in view is not handed on again ([`transfer::scan::Debounce`]); the rest is dropped
/// without a word. Holds no link: the debounce keeps a checksum.
#[derive(Debug, Clone)]
pub struct ScanDoor {
    messages: UnboundedSender<Message>,
    debounce: std::sync::Arc<std::sync::Mutex<transfer::scan::Debounce>>,
}

impl ScanDoor {
    /// A code the scanner decoded `now`; whether it went on to the collector. Its answer
    /// comes back through [`transfer::scan::CodeScanner::answer`].
    pub fn decoded(&self, text: &str, now: std::time::Instant) -> bool {
        if !transfer::scan::is_link(text) {
            return false;
        }
        let fresh = self
            .debounce
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admit(text, now);
        fresh
            && self
                .messages
                .send(Message::Ui(UiIntent::ScannedLink(cut_link(text))))
                .is_ok()
    }

    /// What the platform reports about its scanner. A scanner that opens starts with an
    /// empty debounce.
    pub fn report(&self, event: transfer::scan::ScanEvent) {
        if event == transfer::scan::ScanEvent::Opened {
            self.debounce
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reset();
        }
        let _ = self.messages.send(Message::Ui(UiIntent::Scanner(event)));
    }
}

#[cfg(test)]
impl ScanDoor {
    /// A door and what goes through it, without a controller.
    pub(crate) fn for_tests() -> (Self, tokio::sync::mpsc::UnboundedReceiver<Message>) {
        let (messages, rx) = tokio::sync::mpsc::unbounded_channel();
        (
            Self {
                messages,
                debounce: std::sync::Arc::default(),
            },
            rx,
        )
    }
}

impl Controller {
    /// The way in for transfer links from outside the app.
    #[must_use]
    pub fn link_opener(&self) -> LinkOpener {
        LinkOpener {
            messages: self.messages.clone(),
        }
    }

    /// The way in for the platform's camera scanner ([`Options::scanner`]).
    #[must_use]
    pub fn scan_door(&self) -> ScanDoor {
        ScanDoor {
            messages: self.messages.clone(),
            debounce: std::sync::Arc::default(),
        }
    }
}

impl Controller {
    /// The way in for workout files handed to the app from outside ("Open with", "Share"):
    /// see [`open_with`].
    #[must_use]
    pub fn workout_file_opener(&self) -> open_with::WorkoutFileOpener {
        open_with::WorkoutFileOpener {
            messages: self.messages.clone(),
        }
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Where the controller takes its settings and feature overrides from.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The settings file; `None` keeps settings in memory only.
    pub settings_path: Option<std::path::PathBuf>,
    /// Feature overrides as in `FENNECPACE_FEATURES` (`key1,key2`), not persisted.
    pub features: Option<String>,
    /// Where an exported file goes; `None`: where the user says in the system's "Save as"
    /// dialog ([`export::DialogExporter`]), without one a file in the user's documents or
    /// downloads folder ([`export::FileExporter`]).
    pub exporter: Option<std::sync::Arc<dyn export::ReportExporter>>,
    /// How a data file to import is picked ([`backup::pick`]). `None`: the system's file dialog
    /// ([`backup::pick::SystemDialog`]), without one the app's own chooser of the
    /// `fennecpace-data-*.json` files in the folders of [`export::FileExporter`], when
    /// `exporter` is `None` too (the desktop); otherwise no import is offered.
    pub import_from: Option<std::sync::Arc<dyn backup::pick::ImportPicker>>,
    /// What keeps the display on during a run; `None`: the keeper of this platform
    /// ([`screen::platform`]), if it has one.
    pub screen: Option<std::sync::Arc<dyn screen::ScreenKeeper>>,
    /// Who says the voice cues; `None`: nobody ([`speech::NoSpeech`]).
    /// [`Self::from_env`] takes the desktop's ([`speech::platform`]).
    pub speaker: Option<std::sync::Arc<dyn speech::Speaker>>,
    /// The foot pod that sends speed to a watch; `None`: none ([`foot_pod::NoFootPod`]).
    /// [`Self::from_env`] takes the desktop's ([`foot_pod::platform`]).
    pub foot_pod: Option<std::sync::Arc<dyn foot_pod::FootPodLink>>,
    /// Where the offset of local time comes from, for dates and file names; `None`: this
    /// platform's ([`local_time::platform`]: the system's zone on the desktop).
    pub zone: Option<std::sync::Arc<dyn local_time::Zone>>,
    /// The app's own camera scanner for the device transfer's codes ("Scan codes"); `None`:
    /// none, and none is offered. Android: the phone's, with a camera. Linux and Windows: the
    /// computer's ([`transfer::webcam`]), set by [`run_with_file`] and offered while a camera
    /// is listed. Its codes come in through [`Controller::scan_door`].
    pub scanner: Option<std::sync::Arc<dyn transfer::scan::CodeScanner>>,
}

impl Options {
    /// The platform settings path (or `FENNECPACE_CONFIG_DIR`) and `FENNECPACE_FEATURES`.
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            settings_path: persist::settings_path(),
            features: std::env::var(fennecpace_core::features::ENV_VAR).ok(),
            exporter: None,
            import_from: None,
            screen: None,
            speaker: Some(speech::platform(
                persist::settings_path()
                    .as_deref()
                    .and_then(std::path::Path::parent)
                    .map(|dir| dir.join(voices::DIR)),
            )),
            foot_pod: foot_pod::platform(),
            zone: None,
            scanner: None,
        }
    }
}

/// Loads the settings and saved workouts, builds the model and starts the driver thread for
/// `window`. No update checks: see [`attach_with_updates`].
///
/// # Errors
///
/// The driver thread could not be spawned.
pub fn attach(window: &ui::AppWindow, options: Options) -> std::io::Result<Controller> {
    attach_with_updates(window, options, None)
}

/// As [`attach`], with update checks through the platform's `installer` (Settings, "About").
/// `None`: the version is shown and nothing is asked.
///
/// # Errors
///
/// The driver thread could not be spawned.
pub fn attach_with_updates(
    window: &ui::AppWindow,
    options: Options,
    installer: Option<std::sync::Arc<dyn update::Installer>>,
) -> std::io::Result<Controller> {
    let updates = installer.map(update::Updates::new);
    // The last resort is the folder of the settings file.
    let fallback = options
        .settings_path
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(std::path::Path::to_path_buf);
    let desktop = options
        .exporter
        .is_none()
        .then(|| export::FileExporter::platform(fallback));
    // On the desktop the system's file dialog picks the data file to import; without one the
    // app's own chooser lists the data files where exports go.
    let import = options.import_from.or_else(|| {
        let folders = desktop.as_ref()?.folders().to_vec();
        #[cfg(any(windows, target_os = "linux"))]
        let picker = backup::pick::SystemDialog::new(folders)
            .map(|p| std::sync::Arc::new(p) as std::sync::Arc<dyn backup::pick::ImportPicker>);
        #[cfg(not(any(windows, target_os = "linux")))]
        let picker = backup::pick::DataFolders::new(folders)
            .map(|p| std::sync::Arc::new(p) as std::sync::Arc<dyn backup::pick::ImportPicker>);
        picker
    });
    // Session logs live next to the settings file; without one there is no place for them.
    let logs = options
        .settings_path
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(|dir| dir.join(runlog::writer::DIR_NAME));
    // Downloaded voices live next to the settings file too.
    let downloads = options
        .settings_path
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(|dir| voices::Voices::new(dir.join(voices::DIR)));
    // And so do the pictures of the map.
    let tiles = options
        .settings_path
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(|dir| map_tiles::MapTiles::new(dir.join(map_tiles::DIR)));
    let exporter = match (options.exporter, desktop) {
        (Some(exporter), _) => exporter,
        // The system's "Save as" dialog asks where; without one the usual folders take it.
        #[cfg(any(windows, target_os = "linux"))]
        (None, Some(desktop)) => std::sync::Arc::new(export::DialogExporter::new(desktop)),
        #[cfg(not(any(windows, target_os = "linux")))]
        (None, Some(desktop)) => std::sync::Arc::new(desktop),
        (None, None) => std::sync::Arc::new(export::FileExporter::new(Vec::new())),
    };
    let mut store = Store::new(options.settings_path);
    let (settings, loaded) = store.load();
    report_load("settings", &loaded);
    let settings_problem = match &loaded {
        Loaded::Read(_) | Loaded::Missing => None,
        Loaded::Corrupt { .. } => Some(
            "The settings file was damaged. All settings are at their defaults, also your speed and incline limits.",
        ),
        Loaded::Newer { .. } | Loaded::Unreadable(_) => Some(
            "The settings file could not be read. All settings are at their defaults for now, also your speed and incline limits.",
        ),
    };
    let (saved, loaded) = store.load_workouts();
    report_load("workouts", &loaded);
    let workouts_lost = !matches!(loaded, Loaded::Read(_) | Loaded::Missing);
    let (devices, loaded) = store.load_devices();
    report_load("devices", &loaded);
    let devices_lost = !matches!(loaded, Loaded::Read(_) | Loaded::Missing);
    let (sync, sync_file, sync_lock) = open_sync(&mut store);
    let keeper = options.screen.or_else(screen::platform);
    let speaker = options
        .speaker
        .unwrap_or_else(|| std::sync::Arc::new(speech::NoSpeech));
    let foot_pod = options
        .foot_pod
        .unwrap_or_else(|| std::sync::Arc::new(foot_pod::NoFootPod));
    let zone = options.zone.unwrap_or_else(local_time::platform);
    let scanner = options.scanner;
    let kept_scanner = scanner.clone();
    let voice_cues = settings.voice_cues;
    // The voice choice is offered where the built-in voice speaks and voices can be kept.
    let downloads = downloads.filter(|_| speaker.voices());
    let downloaded = downloads
        .as_ref()
        .map(voices::Voices::scan)
        .unwrap_or_default();
    let mut app = App::new(settings, options.features.as_deref())
        .with_workouts(saved)
        .with_saved_devices(devices)
        .with_sync(sync, sync_file)
        .with_data_import(import.as_ref().map(|p| p.hint()))
        .with_screen_keeper(keeper.is_some())
        .with_voice(speaker.available())
        .with_voice_hint(speaker.install_hint())
        .with_foot_pod(foot_pod.available())
        .with_map_pictures(tiles.is_some())
        .with_code_scanner(scanner.as_ref().is_some_and(|s| s.available()))
        .with_voices(
            downloads.is_some(),
            model::voices::VoiceChoice::BUNDLED,
            &downloaded,
        );
    if let Some(why) = settings_problem {
        app = app.with_startup_problem("Settings lost", why);
    }
    if workouts_lost {
        app = app.with_startup_problem(
            "Workouts not loaded",
            "The file with your saved workouts could not be read. It was kept.",
        );
    }
    if devices_lost {
        app = app.with_startup_problem(
            "Devices not loaded",
            "The file with your saved devices could not be read. It was kept.",
        );
    }
    speaker.use_voice(app.speaking_voice());
    // The built-in voice loads its model in the background now, so the first cue is not late.
    if voice_cues {
        speaker.prepare();
    }
    if let Some(updates) = &updates {
        app = if updates.store_updates() {
            app.updated_by_store()
        } else {
            app.with_updates(updates.kind(), updates.policy().clone())
        };
    }

    let (messages, rx) = tokio::sync::mpsc::unbounded_channel();
    bind::wire(window, &messages);
    // The safety notice is up from the first frame, before the driver's first view.
    bind::safety_notice(window, &app.view().safety_notice, None);
    licences::show(window, &licences::installed());
    privacy::show(window);
    third_party::show(window);
    let mut show = bind::pusher(window.as_weak());
    // The display is kept on from the view the window gets; the keeper's own thread does the
    // asking. Without a thread the run goes on with the screen as the system keeps it.
    let mut screen = keeper.and_then(|keeper| match screen::ScreenLink::spawn(keeper) {
        Ok(link) => Some(link),
        Err(error) => {
            eprintln!("fennecpace: the screen cannot be kept on: {error}");
            None
        }
    });
    let push = move |view: model::view::View| {
        if let Some(screen) = screen.as_mut() {
            screen.want(view.screen_on);
        }
        show(view);
    };
    let audio = driver::Audio {
        player: sound::default_player(),
        voice: speech::Voice::new(speaker),
        pod: foot_pod::Pod::new(foot_pod),
    };
    let thread = std::thread::Builder::new()
        .name("fennecpace-controller".to_owned())
        .spawn(move || {
            let folders = driver::Folders {
                logs,
                import,
                updates,
                voices: downloads,
                tiles,
                zone: Some(zone),
                scanner,
            };
            // Held as long as this window syncs.
            let _sync_lock = sync_lock;
            if let Err(error) = driver::run(app, store, rx, push, audio, exporter, folders) {
                eprintln!("fennecpace: controller stopped: {error}");
            }
        })?;

    // Closing the window during a run would leave the belt without the app's Stop button. The
    // model decides: with no run open it lets the window close at once (through the view, see
    // `bind`); during a run it opens the close sheet, ends the run as Stop would and closes
    // the window afterwards (see `model`, "Closing the window"). Only if the controller is gone,
    // so that nothing could be asked or sent any more, the window closes right here.
    //
    // A kill by the operating system never gets here and cannot be intercepted: the link just
    // drops and the belt keeps whatever the console says.
    let close = messages.clone();
    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        // Text still typed in a workout editor field is committed first (queued before the
        // close request, so it is handled first).
        if let Some(window) = weak.upgrade() {
            window.global::<ui::Workouts>().invoke_flush_draft();
        }
        if close.send(Message::Ui(UiIntent::CloseRequested)).is_ok() {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });

    Ok(Controller {
        messages,
        thread: Some(thread),
        scanner: kept_scanner,
    })
}

/// Reads what the sync remembers, and makes sure that only one window of the app syncs: the
/// lock is held by the file returned.
fn open_sync(
    store: &mut Store,
) -> (
    model::sync::Availability,
    Option<persist::sync::SyncFile>,
    Option<std::fs::File>,
) {
    use model::sync::Availability;
    let Some(path) = store.sync_path() else {
        return (Availability::None, None, None);
    };
    let lock = persist::sync::lock(&path);
    let loaded = persist::sync::load(&path);
    report_load("sync", &loaded);
    // A window that does not sync itself, or cannot, must not drop runs the server has.
    let unreadable = matches!(loaded, Loaded::Newer { .. } | Loaded::Unreadable(_));
    let file = match loaded {
        Loaded::Read(file) => Some(file),
        Loaded::Corrupt { .. } => Some(persist::sync::SyncFile::new(None)),
        // Lost, but there may be more runs than are kept without a server.
        Loaded::Missing if store.runs().keeps_all() => Some(persist::sync::SyncFile::new(None)),
        _ => None,
    };
    store.runs().keep_all(file.is_some() || unreadable);
    match lock {
        Ok(_) if unreadable => (Availability::Unreadable, None, None),
        Ok(lock) => (Availability::Here, file, lock),
        Err(_) => (Availability::OtherWindow, None, None),
    }
}

/// Says on stderr why the file of `what` ("settings", "workouts", "devices") was not loaded.
fn report_load<T>(what: &str, loaded: &Loaded<T>) {
    let why = match loaded {
        Loaded::Read(_) | Loaded::Missing => return,
        Loaded::Corrupt {
            error,
            backup: Some(backup),
        } => format!(
            "is damaged ({error}); moved to {}, starting without it",
            backup.display()
        ),
        Loaded::Corrupt {
            error,
            backup: None,
        } => format!(
            "is damaged ({error}) and could not be moved; starting without it and not saving \
             {what} this session"
        ),
        Loaded::Newer { version } => format!(
            "has version {version}, newer than this FennecPace understands; starting without it \
             and not saving {what} this session"
        ),
        Loaded::Unreadable(error) => format!(
            "could not be read ({error}); starting without it and not saving {what} this session"
        ),
    };
    eprintln!("fennecpace: the {what} file {why}");
}

/// Opens the main window and runs the UI event loop until the window closes. No file is
/// opened: see [`run_with_file`].
///
/// # Errors
///
/// Returns an error if no windowing backend can be created, the controller cannot start or the
/// event loop fails.
pub fn run() -> Result<(), slint::PlatformError> {
    run_with_file(None)
}

/// As [`run`], with a workout file from the command line (`fennecpace <path>`, a double click
/// on the file). If an instance of this user is running already, the file goes there and this
/// start ends without a window (see `handoff`); otherwise this window offers it as "Import
/// workouts" would. A start without a file never asks for a running instance.
///
/// # Errors
///
/// As [`run`].
pub fn run_with_file(file: Option<std::path::PathBuf>) -> Result<(), slint::PlatformError> {
    #[cfg(any(windows, target_os = "linux"))]
    let place = handoff::Place::from_env();
    #[cfg(any(windows, target_os = "linux"))]
    let file = file.map(|file| handoff::absolute(&file));
    #[cfg(any(windows, target_os = "linux"))]
    if let (Some(place), Some(file)) = (&place, &file)
        && handoff::hand_over(place, file)
    {
        return Ok(());
    }
    let window = ui::AppWindow::new()?;
    // Lets desktops match the window to the installed desktop entry and its icon. Must come after
    // the window is created (that selects the platform; before it this call fails) and before it
    // is shown.
    slint::set_xdg_app_id("fennecpace")?;
    // Unpacked from an archive there is no desktop entry: write the user's own, so the window
    // gets its icon and the launcher lists the program, and workout files open with it.
    #[cfg(target_os = "linux")]
    if let Some(places) = desktop_entry::Places::from_env() {
        let _ = desktop_entry::ensure(&places);
        let _ = desktop_entry::ensure_mime(&places, &desktop_entry::refresh_mime);
    }
    #[cfg_attr(
        not(any(windows, target_os = "linux")),
        allow(unused_mut, reason = "only the desktop adds its scanner")
    )]
    let mut options = Options::from_env();
    // "Scan codes" with a camera of the computer: offered once a camera is listed.
    #[cfg(any(windows, target_os = "linux"))]
    let webcam = transfer::webcam::DesktopScanner::platform();
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(webcam) = &webcam {
        options.scanner = Some(std::sync::Arc::new(webcam.clone()));
    }
    // Downloads go next to the settings file, in a folder of their own.
    let staging = options
        .settings_path
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(|dir| dir.join(update::STAGING_DIR));
    let installer = update::desktop::platform(staging);
    let controller = attach_with_updates(&window, options, installer)
        .map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(webcam) = &webcam {
        transfer::webcam::sheet::connect(&window, webcam, controller.scan_door());
    }
    // Files opened while this window is up come here, if no other instance receives already.
    #[cfg(any(windows, target_os = "linux"))]
    let _listening = place.and_then(|place| {
        let opener = controller.workout_file_opener();
        let weak = window.as_weak();
        let deliver = move |path: std::path::PathBuf| {
            opener.open(handoff::picked(path));
            // To the front, as far as the desktop lets a program do that.
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = weak.upgrade() {
                    window.window().set_minimized(false);
                    let _ = window.show();
                }
            });
        };
        match handoff::listen(&place, Box::new(deliver)) {
            Ok(listening) => listening,
            Err(error) => {
                eprintln!("fennecpace: files opened later get a window of their own: {error}");
                None
            }
        }
    });
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(file) = file {
        controller.workout_file_opener().open(handoff::picked(file));
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = file;
    let result = window.run();
    controller.shut_down();
    result
}

#[cfg(test)]
mod scan_door_tests {
    use std::time::{Duration, Instant};

    use super::{Message, ScanDoor, UiIntent};
    use crate::transfer::scan::{Closed, REPEAT, ScanEvent};

    fn door() -> (ScanDoor, tokio::sync::mpsc::UnboundedReceiver<Message>) {
        let (messages, rx) = tokio::sync::mpsc::unbounded_channel();
        let door = ScanDoor {
            messages,
            debounce: std::sync::Arc::default(),
        };
        (door, rx)
    }

    fn handed(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Message>) -> Vec<UiIntent> {
        let mut out = Vec::new();
        while let Ok(message) = rx.try_recv() {
            if let Message::Ui(intent) = message {
                out.push(intent);
            }
        }
        out
    }

    #[test]
    fn only_the_apps_links_go_on_and_the_rest_is_dropped_without_a_word() {
        let (door, mut rx) = door();
        let now = Instant::now();
        assert!(!door.decoded("https://example.com/", now));
        assert!(!door.decoded("WIFI:S:home;T:WPA;P:secret;;", now));
        assert!(!door.decoded("", now));
        assert!(handed(&mut rx).is_empty());

        assert!(door.decoded("FENNECPACE://data?1ABC", now));
        let intents = handed(&mut rx);
        assert!(
            matches!(
                intents.as_slice(),
                [UiIntent::ScannedLink(text)] if text.expose() == "FENNECPACE://data?1ABC"
            ),
            "{intents:?}"
        );
    }

    #[test]
    fn the_code_in_view_goes_on_once_until_the_scanner_opens_again() {
        let (door, mut rx) = door();
        let start = Instant::now();
        assert!(door.decoded("fennecpace://data?1A", start));
        assert!(!door.decoded("fennecpace://data?1A", start + Duration::from_millis(100)));
        assert!(door.decoded("fennecpace://data?1B", start + Duration::from_millis(200)));
        assert_eq!(handed(&mut rx).len(), 2);

        door.report(ScanEvent::Opened);
        assert!(door.decoded("fennecpace://data?1B", start + Duration::from_millis(300)));
        assert!(!door.decoded("fennecpace://data?1B", start + REPEAT));
        let intents = handed(&mut rx);
        assert!(matches!(intents[0], UiIntent::Scanner(ScanEvent::Opened)));
        assert_eq!(intents.len(), 2, "{intents:?}");
    }

    #[test]
    fn a_text_longer_than_a_link_is_cut_before_it_goes_on() {
        let (door, mut rx) = door();
        let long = format!(
            "fennecpace://data?1{}",
            "A".repeat(crate::transfer::link::MAX_LINK_BYTES * 2)
        );
        assert!(door.decoded(&long, Instant::now()));
        let intents = handed(&mut rx);
        assert!(
            matches!(
                intents.as_slice(),
                [UiIntent::ScannedLink(text)]
                    if text.len() == crate::transfer::link::MAX_LINK_BYTES + 1
            ),
            "{intents:?}"
        );
    }

    #[test]
    fn the_platforms_reports_go_on_as_they_are() {
        let (door, mut rx) = door();
        door.report(ScanEvent::Closed(Closed::Back));
        door.report(ScanEvent::Denied { for_good: true });
        let intents = handed(&mut rx);
        assert!(matches!(
            intents.as_slice(),
            [
                UiIntent::Scanner(ScanEvent::Closed(Closed::Back)),
                UiIntent::Scanner(ScanEvent::Denied { for_good: true })
            ]
        ));
    }
}
