//! Settings keeps every row of a tab in its place whatever is switched: the real `AppWindow`,
//! binding and driver thread, headless, at a phone width and three desktop widths. Per tab:
//! every row of the tab is there, once, and no row of another tab; then each switch of the tab
//! is switched one way and back, and no row moves or changes size. The documented folding is
//! the one exception, and there only rows below the fold may move: the zone editor under
//! "Heart-rate zones" (switched by the zones and by the sensors), and the Developer section at
//! the bottom of About. Inside an open Developer section the "Session log" switch moves
//! nothing, and neither does an update that is offered (About: status, note, enabled buttons).
//! In Sound the Voice row keeps its place and size whatever voice is picked and whatever its
//! line and button say (a download's percentage, Download, Cancel, Remove), the phone's states
//! included (the system's voice picked by default, Kathleen to download); and in every state, at
//! every width, the voice's choice and its buttons lie inside the row, so the choice gets the
//! whole width of the voice's name. In Pace (tab 6, after Heart rate in the tab bar) a threshold
//! pace or heart rate typed and cleared and a zone's range changed and reset move nothing.
//!
//! Elements are found by their ids, which debug builds carry (see `build.rs`). The Slint
//! testing platform allows one event loop per process: one test in this file (the search has
//! its own file, `settings_search.rs`).

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::ui::{
    AppWindow, Nav, PaceAction, Page, SettingOption, Settings, Troubleshooting, Updates, YourData,
};
use fennecpace::{Options, attach};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalSize, Model};

/// A watchdog, not a measure: the walk takes about two minutes on a developer's machine and
/// over three on a CI runner with two cores, and it grows with every tab and row.
const LIMIT: Duration = Duration::from_secs(600);
/// Window sizes (logical px): a phone, and three desktop windows. Tall enough to hold a whole
/// tab unscrolled: only elements inside the window are found.
const SIZES: [(f32, f32); 4] = [
    (360.0, 9000.0),
    (1024.0, 9000.0),
    (1536.0, 9000.0),
    (2560.0, 9000.0),
];
/// Below this width the page is the phone layout (`Theme.phone-breakpoint`): no Density row.
const PHONE_BELOW: f32 = 760.0;

/// The rows of each tab, by id in `SettingsPage`, with how many of each the tab shows.
/// "density" is on desktops only, "import-data" where the platform can import, "hr-max" while
/// zones are in use (the test starts with them on). "send-to-phone" and "receive-data" (the
/// device transfer) are always there, with no switch.
const TABS: [&[(&str, usize)]; 7] = [
    &[
        ("units", 1),
        ("quick-speeds", 1),
        ("quick-inclines", 1),
        ("auto-lap", 1),
        ("custom-lap-row", 1),
        ("auto-lap-in-workouts", 1),
        ("keep-screen-on", 1),
        // Where the platform can pin the app (the test switches that on).
        ("pin-app-row", 1),
        ("export-fit", 1),
        ("density", 1),
    ],
    &[
        ("sounds", 1),
        ("volume", 1),
        ("countdown-beeps", 1),
        ("lap-sound", 1),
        ("voice-cues", 1),
        // The voice choice (the test's platform offers it).
        ("voice", 1),
        // One per voice cue kind (see `Settings.voice-messages`).
        ("voice-kind", 5),
        ("always-on", 1),
    ],
    &[
        ("heart-rate-sensors", 1),
        ("heart-rate-zones", 1),
        ("hr-max", 1),
    ],
    &[
        ("max-speed", 1),
        ("max-incline", 1),
        ("ramp-rate", 1),
        ("ramp-lead", 1),
        ("gentle-stop", 1),
        ("gentle-stop-speed-row", 1),
        ("machine-check", 1),
    ],
    &[
        ("export-data", 1),
        ("import-data", 1),
        ("export-debug", 1),
        ("send-to-phone", 1),
        ("receive-data", 1),
        ("zwift-row", 1),
        ("zwift-pace-row", 1),
    ],
    &[
        ("version", 1),
        ("update-checks", 1),
        ("discord", 1),
        ("licences", 1),
        ("safety", 1),
        ("developer", 1),
    ],
    // Pace (tab 6; in the tab bar it stands after Heart rate).
    &[
        ("pace-zones-row", 1),
        ("pace-list", 1),
        ("threshold-pace-row", 1),
        ("suggest-zones", 1),
        ("threshold-hr-row", 1),
        ("suggest-hr-zones", 1),
    ],
];
/// Ids measured besides the rows: the tab bar, and the rows inside Developer.
const OTHERS: [&str; 2] = ["tabs", "developer-row"];
/// Rounding of the layout.
const SLACK: f32 = 0.5;
/// Joe's and the system voice's places in the voice list.
const JOE: i32 = 4;
const NORMAN: i32 = 7;
const SYSTEM: i32 = 9;

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-settings-tabs-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// No display to keep on in this test.
#[derive(Debug)]
struct NoScreen;

impl fennecpace::screen::ScreenKeeper for NoScreen {
    fn keep_on(&self, _on: bool) -> Result<(), String> {
        Ok(())
    }
}

/// Place and size of an element: x, y, width, height.
type Rect = (f32, f32, f32, f32);
/// Every shown instance of every id, top to bottom.
type Layout = BTreeMap<&'static str, Vec<Rect>>;

fn all_ids() -> impl Iterator<Item = &'static str> {
    TABS.iter()
        .flat_map(|t| t.iter().map(|(id, _)| *id))
        .chain(OTHERS)
}

fn measure(window: &AppWindow) -> Layout {
    all_ids()
        .map(|id| {
            let mut rects: Vec<Rect> =
                ElementHandle::find_by_element_id(window, &format!("SettingsPage::{id}"))
                    .filter_map(|e| {
                        let at = e.absolute_position();
                        let size = e.size();
                        (size.width > 0.0 && size.height > 0.0).then_some((
                            at.x,
                            at.y,
                            size.width,
                            size.height,
                        ))
                    })
                    .collect();
            rects.sort_by(|a, b| a.1.total_cmp(&b.1));
            (id, rects)
        })
        .collect()
}

fn unchanged(a: Rect, b: Rect) -> bool {
    (a.0 - b.0).abs() <= SLACK
        && (a.1 - b.1).abs() <= SLACK
        && (a.2 - b.2).abs() <= SLACK
        && (a.3 - b.3).abs() <= SLACK
}

/// What may move when a switch is switched.
#[derive(Debug, Clone, Copy)]
enum Fold {
    /// Nothing.
    None,
    /// Everything that starts below the bottom of this row (it folds a body under it).
    Under(&'static str),
    /// This element and everything below its top (it opens or closes itself).
    From(&'static str),
}

/// One switch of a tab: read it, switch it (through the same callbacks as the UI).
struct Switch {
    name: &'static str,
    get: fn(&AppWindow) -> bool,
    set: fn(&AppWindow, bool),
    fold: Fold,
}

/// A platform that speaks and offers the voice choice (as with the built-in voice installed),
/// so the Voice row is there. Says nothing.
#[derive(Debug)]
struct Voices;

impl fennecpace::speech::Speaker for Voices {
    fn available(&self) -> bool {
        true
    }

    fn voices(&self) -> bool {
        true
    }

    fn speak(&self, _text: &str) -> Result<(), String> {
        Ok(())
    }

    fn stop(&self) -> Result<(), String> {
        Ok(())
    }
}

fn option(window: &AppWindow, option: SettingOption, on: bool) {
    window.global::<Settings>().invoke_set_option(option, on);
}

fn feature(window: &AppWindow, key: &str, on: bool) {
    window
        .global::<Settings>()
        .invoke_set_feature(key.into(), on);
}

fn developer_feature(window: &AppWindow, key: &str) -> bool {
    window
        .global::<Settings>()
        .get_developer_features()
        .iter()
        .any(|f| f.key == key && f.enabled)
}

/// About offers an update: both lines filled, the buttons enabled. Set straight on the global:
/// this test runs without an updater, so the model never writes these and they stay as set.
fn offer_update(window: &AppWindow, on: bool) {
    let updates = window.global::<Updates>();
    updates.set_line(
        if on {
            "Version 0.7.2 is available."
        } else {
            ""
        }
        .into(),
    );
    updates.set_note(if on { "Finish the run first." } else { "" }.into());
    updates.set_has_page(on);
    updates.set_can_update(on);
    updates.set_can_check(on);
}

/// The Voice row's line and button as the model shows them for the built-in voice.
fn voice_built_in(window: &AppWindow) {
    let settings = window.global::<Settings>();
    settings.set_voice_status("Built in".into());
    settings.set_voice_action("".into());
}

/// A download of Joe running (`on`): the percentage line and "Cancel". Set straight on the
/// global: the test must not download, and the model leaves these as set until its own view of
/// them changes. Off: back to what the model shows.
fn voice_downloading(window: &AppWindow, on: bool) {
    if on {
        let settings = window.global::<Settings>();
        settings.set_voice_status("Downloading… 42%. Until then: Kathleen".into());
        settings.set_voice_action("Cancel".into());
    } else {
        voice_built_in(window);
    }
}

/// Joe downloaded and chosen (`on`): "Downloaded" and "Remove". Set as above.
fn voice_downloaded(window: &AppWindow, on: bool) {
    if on {
        let settings = window.global::<Settings>();
        settings.set_voice_index(JOE);
        settings.set_voice_status("Downloaded".into());
        settings.set_voice_action("Remove".into());
    } else {
        window.global::<Settings>().set_voice_index(0);
        voice_built_in(window);
    }
}

/// The phone's default (`on`): the system's voice picked, no button. Set as above.
fn voice_phone_system(window: &AppWindow, on: bool) {
    if on {
        let settings = window.global::<Settings>();
        settings.set_voice_index(SYSTEM);
        settings.set_voice_status("The device's own speech".into());
        settings.set_voice_action("".into());
    } else {
        window.global::<Settings>().set_voice_index(0);
        voice_built_in(window);
    }
}

/// The phone with Kathleen picked and not downloaded (`on`): her line and "Download". Set as
/// above.
fn voice_phone_kathleen(window: &AppWindow, on: bool) {
    if on {
        let settings = window.global::<Settings>();
        settings.set_voice_status("Not downloaded yet (63 MB). Until then: System voice".into());
        settings.set_voice_action("Download".into());
    } else {
        voice_built_in(window);
    }
}

/// Where the Voice row's choice or its buttons stick out of the row (at the window's width,
/// in the state shown); `None` when all lie inside, or the row is not shown.
fn voice_overflow(window: &AppWindow) -> Option<String> {
    let row = ElementHandle::find_by_element_id(window, "SettingsPage::voice")
        .find(|e| e.size().width > 0.0)?;
    let (left, right) = (
        row.absolute_position().x,
        row.absolute_position().x + row.size().width,
    );
    let (top, bottom) = (
        row.absolute_position().y,
        row.absolute_position().y + row.size().height,
    );
    let settings = window.global::<Settings>();
    let action = settings.get_voice_action();
    let mut labels = vec!["Voice", "Test the voice"];
    if !action.is_empty() {
        labels.push(action.as_str());
    }
    let mut out = Vec::new();
    for label in labels {
        // Only what lies in the row's height: the same words elsewhere do not count.
        let shown: Vec<ElementHandle> = ElementHandle::find_by_accessible_label(window, label)
            .filter(|e| {
                let (y, h) = (e.absolute_position().y, e.size().height);
                e.size().width > 0.0 && y >= top - SLACK && y + h <= bottom + SLACK
            })
            .collect();
        if shown.is_empty() {
            out.push(format!("{label} not found"));
        }
        for e in shown {
            let (x, w) = (e.absolute_position().x, e.size().width);
            if x < left - SLACK || x + w > right + SLACK {
                out.push(format!(
                    "{label} at {x}..{} outside the row {left}..{right}",
                    x + w
                ));
            }
        }
    }
    (!out.is_empty()).then(|| {
        format!(
            "voice {} ({}): {}",
            settings.get_voice_index(),
            settings.get_voice_status(),
            out.join("; ")
        )
    })
}

/// The switches per tab, in the order they are switched.
fn switches(tab: usize) -> Vec<Switch> {
    match tab {
        0 => vec![
            Switch {
                name: "Auto lap in workouts",
                get: |w| w.global::<Settings>().get_auto_lap_in_workouts(),
                set: |w, on| option(w, SettingOption::AutoLapInWorkouts, on),
                fold: Fold::None,
            },
            Switch {
                name: "Keep the screen on",
                get: |w| w.global::<Settings>().get_keep_screen_on(),
                set: |w, on| option(w, SettingOption::KeepScreenOn, on),
                fold: Fold::None,
            },
            Switch {
                name: "Pin the app",
                get: |w| w.global::<Settings>().get_pin_app(),
                set: |w, on| option(w, SettingOption::PinApp, on),
                fold: Fold::None,
            },
            Switch {
                name: "Export FIT on Finish",
                get: |w| w.global::<Settings>().get_export_fit_on_finish(),
                set: |w, on| option(w, SettingOption::ExportFitOnFinish, on),
                fold: Fold::None,
            },
        ],
        1 => vec![
            Switch {
                name: "Sounds",
                get: |w| w.global::<Settings>().get_sounds(),
                set: |w, on| option(w, SettingOption::Sounds, on),
                fold: Fold::None,
            },
            Switch {
                name: "Countdown beeps",
                get: |w| w.global::<Settings>().get_countdown_beeps(),
                set: |w, on| option(w, SettingOption::CountdownBeeps, on),
                fold: Fold::None,
            },
            Switch {
                name: "Sound on lap",
                get: |w| w.global::<Settings>().get_lap_sound(),
                set: |w, on| option(w, SettingOption::LapSound, on),
                fold: Fold::None,
            },
            // Picking a voice that is not downloaded (through the model): its line says the
            // voice before speaks, and "Download" comes beside the choice.
            Switch {
                name: "Voice Joe picked",
                get: |w| w.global::<Settings>().get_voice_index() == JOE,
                set: |w, on| {
                    w.global::<Settings>()
                        .invoke_set_voice(if on { JOE } else { 0 })
                },
                fold: Fold::None,
            },
            // A newer voice, near the end of the list.
            Switch {
                name: "Voice Norman picked",
                get: |w| w.global::<Settings>().get_voice_index() == NORMAN,
                set: |w, on| {
                    w.global::<Settings>()
                        .invoke_set_voice(if on { NORMAN } else { 0 })
                },
                fold: Fold::None,
            },
            Switch {
                name: "Voice downloading",
                get: |w| w.global::<Settings>().get_voice_action() == "Cancel",
                set: voice_downloading,
                fold: Fold::None,
            },
            Switch {
                name: "Voice downloaded",
                get: |w| w.global::<Settings>().get_voice_action() == "Remove",
                set: voice_downloaded,
                fold: Fold::None,
            },
            // The phone: the system's voice by default, Kathleen downloaded on demand.
            Switch {
                name: "Phone: system voice",
                get: |w| w.global::<Settings>().get_voice_index() == SYSTEM,
                set: voice_phone_system,
                fold: Fold::None,
            },
            Switch {
                name: "Phone: Kathleen to download",
                get: |w| w.global::<Settings>().get_voice_action() == "Download",
                set: voice_phone_kathleen,
                fold: Fold::None,
            },
            // A kind that asks nothing before it goes off ("Connection lost" would).
            Switch {
                name: "Next step (voice)",
                get: |w| {
                    w.global::<Settings>()
                        .get_voice_messages()
                        .row_data(1)
                        .is_some_and(|m| m.on)
                },
                set: |w, on| w.global::<Settings>().invoke_set_voice_message(1, on),
                fold: Fold::None,
            },
        ],
        2 => vec![
            Switch {
                name: "Heart-rate zones",
                get: |w| w.global::<Settings>().get_heart_rate_zones(),
                set: |w, on| option(w, SettingOption::HeartRateZones, on),
                fold: Fold::Under("heart-rate-zones"),
            },
            Switch {
                name: "Heart-rate sensors",
                get: |w| w.global::<Settings>().get_heart_rate_sensors(),
                set: |w, on| option(w, SettingOption::HeartRateSensors, on),
                fold: Fold::Under("heart-rate-zones"),
            },
        ],
        3 => vec![
            Switch {
                name: "Ramp lead",
                get: |w| w.global::<Settings>().get_ramp_lead(),
                set: |w, on| option(w, SettingOption::RampLead, on),
                fold: Fold::None,
            },
            Switch {
                name: "Gentle stop",
                get: |w| w.global::<Settings>().get_gentle_stop(),
                set: |w, on| option(w, SettingOption::GentleStop, on),
                fold: Fold::None,
            },
            Switch {
                name: "Check my treadmill",
                get: |w| w.global::<Settings>().get_machine_check(),
                set: |w, on| feature(w, "machine-check", on),
                fold: Fold::None,
            },
        ],
        4 => vec![Switch {
            name: "Zwift workouts",
            get: |w| w.global::<Settings>().get_zwo_workouts(),
            set: |w, on| option(w, SettingOption::ZwoWorkouts, on),
            fold: Fold::None,
        }],
        5 => vec![
            Switch {
                name: "Check for updates",
                get: |w| w.global::<Updates>().get_enabled(),
                set: |w, on| w.global::<Updates>().invoke_set_enabled(on),
                fold: Fold::None,
            },
            Switch {
                name: "Developer open",
                get: |w| w.global::<Settings>().get_developer_open(),
                set: |w, on| w.global::<Settings>().set_developer_open(on),
                fold: Fold::From("developer"),
            },
            Switch {
                name: "Session log",
                get: |w| {
                    developer_feature(w, "run-log") && w.global::<Troubleshooting>().get_recording()
                },
                set: |w, on| feature(w, "run-log", on),
                fold: Fold::None,
            },
            Switch {
                name: "Update offered",
                get: |w| w.global::<Updates>().get_can_update(),
                set: offer_update,
                fold: Fold::None,
            },
        ],
        // Pace: a threshold typed and cleared again, and a zone's range changed and reset.
        // The values stand in fixed slots, so no row moves.
        6 => vec![
            Switch {
                name: "Threshold pace set",
                get: |w| !w.global::<Settings>().get_threshold_pace().is_empty(),
                set: |w, on| {
                    let (action, text) = if on {
                        (PaceAction::ThresholdPaceTyped, "4:25")
                    } else {
                        (PaceAction::ThresholdPaceClear, "")
                    };
                    w.global::<Settings>()
                        .invoke_pace_zone(action, 0, 0, text.into());
                },
                fold: Fold::None,
            },
            Switch {
                name: "Threshold heart rate set",
                get: |w| w.global::<Settings>().get_threshold_hr() > 0,
                set: |w, on| {
                    let (action, text) = if on {
                        (PaceAction::ThresholdHrTyped, "176")
                    } else {
                        (PaceAction::ThresholdHrClear, "")
                    };
                    w.global::<Settings>()
                        .invoke_pace_zone(action, 0, 0, text.into());
                },
                fold: Fold::None,
            },
            Switch {
                name: "Tempo zone changed",
                get: |w| {
                    w.global::<Settings>()
                        .get_pace_zones()
                        .row_data(3)
                        .is_some_and(|z| z.can_reset)
                },
                set: |w, on| {
                    let (action, text) = if on {
                        (PaceAction::FastTyped, "4:30")
                    } else {
                        (PaceAction::Reset, "")
                    };
                    w.global::<Settings>()
                        .invoke_pace_zone(action, 3, 0, text.into());
                },
                fold: Fold::None,
            },
        ],
        _ => Vec::new(),
    }
}

/// One step of the walk: open a tab, or switch a switch to a value.
#[derive(Debug, Clone, Copy)]
enum Step {
    Open(usize),
    /// Tab, switch index, the value it is switched to (`None`: the opposite of its value).
    Flip(usize, usize, Option<bool>),
}

/// The steps for one size: per tab, open it, then switch each switch away and back. The
/// Developer section is closed before "Developer open" and the Session log needs it open, so
/// About switches Developer open first, then the rest, then closes it again.
fn steps() -> Vec<Step> {
    let mut steps = Vec::new();
    for tab in 0..TABS.len() {
        steps.push(Step::Open(tab));
        if tab == 5 {
            // Check for updates away and back; Developer open; Session log and an offered
            // update away and back inside it; Developer closed.
            steps.extend([
                Step::Flip(5, 0, None),
                Step::Flip(5, 0, None),
                Step::Flip(5, 1, Some(true)),
                Step::Flip(5, 2, Some(true)),
                Step::Flip(5, 3, Some(true)),
                Step::Flip(5, 3, Some(false)),
                Step::Flip(5, 2, Some(false)),
                Step::Flip(5, 1, Some(false)),
            ]);
        } else {
            for i in 0..switches(tab).len() {
                steps.push(Step::Flip(tab, i, None));
                steps.push(Step::Flip(tab, i, None));
            }
        }
    }
    steps
}

/// The rows a tab must show at this width.
fn expected(window: &AppWindow, tab: usize, width: f32) -> Vec<(&'static str, usize)> {
    let import = window.global::<YourData>().get_import_available();
    TABS[tab]
        .iter()
        .copied()
        .filter(|(id, _)| match *id {
            "density" => width >= PHONE_BELOW,
            "import-data" => import,
            _ => true,
        })
        .collect()
}

/// The start state: zones on (with sensors), Developer closed, Session log off, no update.
fn reset(window: &AppWindow) {
    option(window, SettingOption::HeartRateSensors, true);
    option(window, SettingOption::HeartRateZones, true);
    feature(window, "run-log", false);
    window.global::<Settings>().set_developer_open(false);
    offer_update(window, false);
    window.global::<Settings>().invoke_set_voice(0);
}

fn at_start(window: &AppWindow) -> bool {
    let settings = window.global::<Settings>();
    settings.get_heart_rate_sensors()
        && settings.get_hr_zones_enabled()
        && !developer_feature(window, "run-log")
        && !window.global::<Troubleshooting>().get_recording()
        && !settings.get_developer_open()
        && settings.get_voice_index() == 0
        && settings.get_voice_action().is_empty()
}

struct Walk {
    size: usize,
    step: usize,
    /// Ticks waited since the step was applied; measured after a few and once the model's view
    /// has come back through the driver, so the layout has settled.
    waited: u32,
    /// The value the current switch is switched to.
    target: bool,
    done: bool,
    /// Per size, per step: the layout after it.
    layouts: Vec<Vec<Layout>>,
    /// Where the Voice row's controls stuck out of it, per width and state.
    overflows: Vec<String>,
}

#[test]
fn settings_rows_stay_in_place_whatever_is_switched() {
    let dir = temp_dir();
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    window.global::<Settings>().set_pin_app_supported(true);
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&dir.join("settings.json"))),
            features: None,
            exporter: None,
            import_from: None,
            screen: Some(Arc::new(NoScreen)),
            speaker: Some(Arc::new(Voices)),
            foot_pod: None,
            zone: None,
            scanner: None,
        },
    )
    .expect("controller");
    window
        .window()
        .set_size(LogicalSize::new(SIZES[0].0, SIZES[0].1));
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Settings);

    let steps = steps();
    let walk = Rc::new(RefCell::new(Walk {
        size: 0,
        step: 0,
        waited: 0,
        target: false,
        done: false,
        layouts: vec![Vec::new(); SIZES.len()],
        overflows: Vec::new(),
    }));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let walk = Rc::clone(&walk);
        let steps = steps.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(30),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let mut walk = walk.borrow_mut();
                if !walk.done {
                    let step = steps[walk.step];
                    if walk.waited == 0 {
                        match step {
                            Step::Open(tab) => {
                                let (width, height) = SIZES[walk.size];
                                w.window().set_size(LogicalSize::new(width, height));
                                reset(&w);
                                w.global::<Settings>()
                                    .set_page_tab(i32::try_from(tab).expect("tab"));
                            }
                            Step::Flip(tab, i, to) => {
                                let switch = &switches(tab)[i];
                                walk.target = to.unwrap_or(!(switch.get)(&w));
                                (switch.set)(&w, walk.target);
                            }
                        }
                    }
                    walk.waited += 1;
                    let ready = match step {
                        Step::Open(_) => at_start(&w),
                        Step::Flip(tab, i, _) => (switches(tab)[i].get)(&w) == walk.target,
                    };
                    if walk.waited > 5 && ready {
                        let layout = measure(&w);
                        let size = walk.size;
                        if let Some(overflow) = voice_overflow(&w) {
                            walk.overflows
                                .push(format!("{}: {overflow}", SIZES[size].0));
                        }
                        walk.layouts[size].push(layout);
                        walk.waited = 0;
                        walk.step += 1;
                        if walk.step == steps.len() {
                            walk.step = 0;
                            walk.size += 1;
                            walk.done = walk.size == SIZES.len();
                        }
                    }
                }
                if walk.done || started.elapsed() > LIMIT {
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }
    slint::run_event_loop_until_quit().expect("event loop");
    let import = window.global::<YourData>().get_import_available();
    let expected_rows: Vec<Vec<Vec<(&str, usize)>>> = SIZES
        .iter()
        .map(|(width, _)| {
            (0..TABS.len())
                .map(|t| expected(&window, t, *width))
                .collect()
        })
        .collect();
    drop(timer);
    controller.shut_down();
    let _ = std::fs::remove_dir_all(&dir);

    let walk = walk.borrow();
    assert!(
        walk.done,
        "stuck at size {} step {:?}",
        walk.size,
        steps.get(walk.step)
    );
    println!("import available: {import}");
    let mut failed = Vec::new();
    for (size, layouts) in walk.layouts.iter().enumerate() {
        let width = SIZES[size].0;
        for (n, step) in steps.iter().enumerate() {
            let now = &layouts[n];
            match *step {
                Step::Open(tab) => {
                    // Every row of the tab, as often as listed; nothing of another tab.
                    let want = &expected_rows[size][tab];
                    for id in all_ids() {
                        let count = want
                            .iter()
                            .find(|(w, _)| *w == id)
                            .map_or(if id == "tabs" { 1 } else { 0 }, |(_, c)| *c);
                        let got = now.get(id).map_or(0, Vec::len);
                        if got != count {
                            failed.push(format!(
                                "{width}: tab {tab}: {id} shown {got} times, not {count}"
                            ));
                        }
                    }
                    // Data: the debug export stands under every other row.
                    let top = |id: &str| now.get(id).and_then(|r| r.first()).map(|r| r.1);
                    if let Some(debug) = top("export-debug")
                        && let Some((id, _)) = want
                            .iter()
                            .find(|(id, _)| *id != "export-debug" && top(id) >= Some(debug))
                    {
                        failed.push(format!("{width}: {id} stands under export-debug"));
                    }
                    println!("{width}: tab {tab}: {now:?}");
                }
                Step::Flip(tab, i, _) => {
                    let switch = &switches(tab)[i];
                    let before = &layouts[n - 1];
                    // Where the fold starts: rows starting at or below it may move.
                    let free_from = match switch.fold {
                        Fold::None => f32::INFINITY,
                        Fold::Under(id) => before
                            .get(id)
                            .and_then(|r| r.first())
                            .map_or(f32::INFINITY, |r| r.1 + r.3 - SLACK),
                        Fold::From(id) => before
                            .get(id)
                            .and_then(|r| r.first())
                            .map_or(f32::INFINITY, |r| r.1 - SLACK),
                    };
                    for (id, rects) in before {
                        let after = now.get(id).cloned().unwrap_or_default();
                        let fixed: Vec<Rect> =
                            rects.iter().copied().filter(|r| r.1 < free_from).collect();
                        let fixed_after: Vec<Rect> =
                            after.iter().copied().filter(|r| r.1 < free_from).collect();
                        let same = fixed.len() == fixed_after.len()
                            && fixed
                                .iter()
                                .zip(&fixed_after)
                                .all(|(a, b)| unchanged(*a, *b));
                        if !same {
                            failed.push(format!(
                                "{width}: {} moved {id}: {fixed:?} -> {fixed_after:?}",
                                switch.name
                            ));
                        }
                    }
                }
            }
        }
        // The folds fold: the zone editor goes with the zones, Developer opens.
        for (n, step) in steps.iter().enumerate() {
            if let Step::Flip(2, 0, _) = step {
                let shown = |l: &Layout| l.get("hr-max").map_or(0, Vec::len);
                let (before, after) = (shown(&layouts[n - 1]), shown(&layouts[n]));
                assert_ne!(
                    before, after,
                    "{width}: the zone editor folds with the zones"
                );
            }
            if let Step::Flip(5, 1, Some(true)) = step {
                let rows = layouts[n].get("developer-row").map_or(0, Vec::len);
                assert_eq!(rows, 2, "{width}: Developer opens with its two rows");
            }
        }
    }
    failed.extend(walk.overflows.iter().cloned());
    // The check above ran: the Voice row was measured with its controls.
    assert!(
        walk.layouts
            .iter()
            .flatten()
            .any(|l| l.get("voice").is_some_and(|r| !r.is_empty())),
        "the Voice row was never shown"
    );
    assert!(failed.is_empty(), "{failed:#?}");
}
