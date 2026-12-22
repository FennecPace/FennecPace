//! The search of the Settings page finds exactly the rows whose title or sub text holds every
//! typed word (any order, any case), each once, from every tab, the closed Developer section
//! included; "No setting matches." when none does; clearing the search shows the tab that was
//! open, with its tab bar. The real `AppWindow`, binding and driver thread, headless, at a
//! phone width and a desktop width.
//!
//! Elements are found by their ids, which debug builds carry (see `build.rs`). The Slint
//! testing platform allows one event loop per process: one test in this file.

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

use fennecpace::ui::{AppWindow, Nav, Page, Settings};
use fennecpace::{Options, attach};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalSize};

const LIMIT: Duration = Duration::from_secs(120);
const SIZES: [(f32, f32); 2] = [(360.0, 9000.0), (1536.0, 9000.0)];
/// The tab open before the search: Treadmill.
const TAB: i32 = 3;

/// Every row id of the page (see `SettingsPage`), and the page's other parts the search swaps.
const IDS: [&str; 52] = [
    "units",
    "quick-speeds",
    "quick-inclines",
    "auto-lap",
    "custom-lap-row",
    "auto-lap-in-workouts",
    "keep-screen-on",
    "pin-app-row",
    "export-fit",
    "density",
    "sounds",
    "volume",
    "countdown-beeps",
    "lap-sound",
    "voice-cues",
    "voice",
    "voice-kind",
    "always-on",
    "heart-rate-sensors",
    "heart-rate-zones",
    "hr-max",
    "max-speed",
    "max-incline",
    "ramp-rate",
    "ramp-lead",
    "gentle-stop",
    "gentle-stop-speed-row",
    "machine-check",
    "export-data",
    "import-data",
    "export-debug",
    "send-to-phone",
    "receive-data",
    "zwift-row",
    "zwift-pace-row",
    "version",
    "update-checks",
    "discord",
    "licences",
    "safety",
    "developer",
    "developer-row",
    "run-panel",
    "sound-panel",
    "treadmill-panel",
    "about-panel",
    "pace-panel",
    "pace-zones-row",
    "threshold-pace-row",
    "threshold-hr-row",
    "tabs",
    "no-match",
];

/// A query and what it shows: ids with their counts (everything else: none).
struct Case {
    query: &'static str,
    shows: &'static [(&'static str, usize)],
}

const CASES: [Case; 39] = [
    // Rows appended to the table and shown on the Data tab.
    Case {
        query: "zwift",
        shows: &[("zwift-row", 1), ("zwift-pace-row", 1)],
    },
    // A row that stands outside its tab's block of the table.
    Case {
        query: "easy walk",
        shows: &[("treadmill-panel", 1), ("gentle-stop-speed-row", 1)],
    },
    // A row shown only where the platform can pin the app, as a group of its own.
    Case {
        query: "recent apps",
        shows: &[("run-panel", 1), ("pin-app-row", 1)],
    },
    // The Pace tab's rows, by title and by sub text.
    Case {
        query: "pace zones",
        shows: &[("pace-panel", 1), ("pace-zones-row", 1)],
    },
    Case {
        query: "does not measure",
        shows: &[
            ("pace-panel", 1),
            ("threshold-pace-row", 1),
            ("threshold-hr-row", 1),
        ],
    },
    // Two words, in titles and sub texts of two tabs ("Manual and auto laps." under Sound on
    // lap); "Density" holds "auto" only, "Sounds" "laps" only.
    Case {
        query: "auto lap",
        shows: &[
            ("run-panel", 1),
            ("auto-lap", 1),
            ("custom-lap-row", 1),
            ("auto-lap-in-workouts", 1),
            ("sound-panel", 1),
            ("lap-sound", 1),
        ],
    },
    // Every word, any order, any case.
    Case {
        query: "SPEED max",
        shows: &[("treadmill-panel", 1), ("max-speed", 1)],
    },
    // A row of the closed Developer section, open among the results.
    Case {
        query: "session log",
        shows: &[("developer", 1), ("developer-row", 1)],
    },
    // A voice cue kind, by its sub text.
    Case {
        query: "workout complete",
        shows: &[("sound-panel", 1), ("voice-kind", 1)],
    },
    // The Voice row: by its title, a voice's name, its download.
    Case {
        query: "voice",
        shows: &[("sound-panel", 1), ("voice-cues", 1), ("voice", 1)],
    },
    Case {
        query: "kathleen",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    // Every other voice by its name.
    Case {
        query: "linda",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    Case {
        query: "Kristin",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    Case {
        query: "cori",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    Case {
        query: "joe",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    Case {
        query: "MIKE",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    Case {
        query: "john",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    Case {
        query: "norman",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    Case {
        query: "bryce",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    Case {
        query: "system voice",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    // The licence notice, in About.
    Case {
        query: "licences",
        shows: &[("about-panel", 1), ("licences", 1)],
    },
    // ... also by the other spelling and the words people look for it by.
    Case {
        query: "License",
        shows: &[("about-panel", 1), ("licences", 1)],
    },
    Case {
        query: "licence",
        shows: &[("about-panel", 1), ("licences", 1)],
    },
    Case {
        query: "third party",
        shows: &[("about-panel", 1), ("licences", 1)],
    },
    Case {
        query: "open source",
        shows: &[("about-panel", 1), ("licences", 1)],
    },
    Case {
        query: "discord",
        shows: &[("about-panel", 1), ("discord", 1)],
    },
    // The safety notice, in About: by its title and by the words of the notice.
    Case {
        query: "safety notice",
        shows: &[("about-panel", 1), ("safety", 1)],
    },
    Case {
        query: "warranty",
        shows: &[("about-panel", 1), ("safety", 1)],
    },
    Case {
        query: "download",
        shows: &[("sound-panel", 1), ("voice", 1)],
    },
    // The import's hint: the system's dialog takes a file from anywhere.
    Case {
        query: "anywhere",
        shows: &[("data-panel", 1), ("import-data", 1)],
    },
    // Device transfer (always there, no switch): by what the rows say, by its old name
    // ("phone"), and by the words people look for them by, which no row shows.
    Case {
        query: "qr code",
        shows: &[("send-to-phone", 1), ("receive-data", 1)],
    },
    Case {
        query: "QR",
        shows: &[("send-to-phone", 1), ("receive-data", 1)],
    },
    Case {
        query: "another device",
        shows: &[("send-to-phone", 1), ("receive-data", 1)],
    },
    Case {
        query: "device transfer",
        shows: &[("send-to-phone", 1), ("receive-data", 1)],
    },
    Case {
        query: "transfer",
        shows: &[("send-to-phone", 1), ("receive-data", 1)],
    },
    Case {
        query: "phone",
        shows: &[("send-to-phone", 1), ("receive-data", 1)],
    },
    Case {
        query: "sync",
        shows: &[("send-to-phone", 1), ("receive-data", 1)],
    },
    Case {
        query: "barcode",
        shows: &[("send-to-phone", 1)],
    },
    Case {
        query: "xyzzy",
        shows: &[("no-match", 1)],
    },
];

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-settings-search-{}-{nanos}",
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

/// How many of each id are shown.
fn count(window: &AppWindow) -> BTreeMap<&'static str, usize> {
    IDS.iter()
        .map(|id| {
            let n = ElementHandle::find_by_element_id(window, &format!("SettingsPage::{id}"))
                .filter(|e| {
                    let size = e.size();
                    size.width > 0.0 && size.height > 0.0
                })
                .count();
            (*id, n)
        })
        .collect()
}

/// One step: a query ("" clears), at a size.
struct Walk {
    size: usize,
    /// Index into the queries: the cases, then "" (cleared).
    step: usize,
    waited: u32,
    done: bool,
    /// Per size, per step.
    counts: Vec<Vec<BTreeMap<&'static str, usize>>>,
}

#[test]
fn settings_search_finds_exactly_the_matching_rows() {
    let dir = temp_dir();
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    window.global::<Settings>().set_pin_app_supported(true);
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&dir.join("settings.json"))),
            // No feature named: the transfer's two rows are there without a switch.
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

    let queries: Vec<&str> = CASES.iter().map(|c| c.query).chain([""]).collect();
    let walk = Rc::new(RefCell::new(Walk {
        size: 0,
        step: 0,
        waited: 0,
        done: false,
        counts: vec![Vec::new(); SIZES.len()],
    }));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let walk = Rc::clone(&walk);
        let queries = queries.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(30),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let mut walk = walk.borrow_mut();
                if !walk.done {
                    let settings = w.global::<Settings>();
                    // At a new size the page is laid out first, then the query is typed.
                    if walk.waited == 0 && walk.step == 0 {
                        let (width, height) = SIZES[walk.size];
                        w.window().set_size(LogicalSize::new(width, height));
                        settings.set_developer_open(false);
                        settings.set_page_tab(TAB);
                    }
                    if walk.waited == 3 {
                        settings.set_search(queries[walk.step].into());
                    }
                    walk.waited += 1;
                    if walk.waited > 8 {
                        let counts = count(&w);
                        let size = walk.size;
                        walk.counts[size].push(counts);
                        walk.waited = 0;
                        walk.step += 1;
                        if walk.step == queries.len() {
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
    let tab = window.global::<Settings>().get_page_tab();
    let developer_open = window.global::<Settings>().get_developer_open();
    drop(timer);
    controller.shut_down();
    let _ = std::fs::remove_dir_all(&dir);

    let walk = walk.borrow();
    assert!(walk.done, "stuck at size {} step {}", walk.size, walk.step);
    // The search neither changes the open tab nor opens Developer.
    assert_eq!(tab, TAB);
    assert!(!developer_open);
    let mut failed = Vec::new();
    for (size, counts) in walk.counts.iter().enumerate() {
        let width = SIZES[size].0;
        for (case, got) in CASES.iter().zip(counts) {
            for id in IDS {
                let want = case
                    .shows
                    .iter()
                    .find(|(w, _)| *w == id)
                    .map_or(0, |(_, n)| *n);
                if got[id] != want {
                    failed.push(format!(
                        "{width}: \"{}\": {id} shown {} times, not {want}",
                        case.query, got[id]
                    ));
                }
            }
        }
        // Cleared: the tab bar and the Treadmill tab again, nothing else.
        let cleared = &counts[CASES.len()];
        for id in IDS {
            let want = usize::from(matches!(
                id,
                "tabs"
                    | "treadmill-panel"
                    | "max-speed"
                    | "max-incline"
                    | "ramp-rate"
                    | "ramp-lead"
                    | "gentle-stop"
                    | "gentle-stop-speed-row"
                    | "machine-check"
            ));
            if cleared[id] != want {
                failed.push(format!(
                    "{width}: cleared: {id} shown {} times, not {want}",
                    cleared[id]
                ));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
