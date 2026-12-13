//! Headless test of an import through a picker that answers later from another thread, as the
//! system's document picker on Android does: the real window, binding and driver thread. The
//! picked copy is checked by the same code as the desktop file, the confirmation shows the
//! document's name and counts, the copy is gone once read, and a cancelled picker leaves no
//! message behind.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::backup::pick::{ImportPicker, PickDone, Picked, PickedFile};
use fennecpace::model::settings::Settings;
use fennecpace::persist::Store;
use fennecpace::ui::{AppWindow, YourData};
use fennecpace::{Options, attach, backup};
use fennecpace_core::session::UnixMillis;
use slint::ComponentHandle;

const LIMIT: Duration = Duration::from_secs(30);

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-import-picker-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Answers each pick from a thread of its own, a little later: first with a copy of a data
/// file, then with "cancelled".
#[derive(Debug)]
struct LaterPicker {
    copy: PathBuf,
    text: String,
    picks: Mutex<u32>,
}

impl ImportPicker for LaterPicker {
    fn pick(&self, done: PickDone) {
        let mut picks = self.picks.lock().expect("lock");
        *picks += 1;
        let answer = if *picks == 1 {
            std::fs::write(&self.copy, &self.text).expect("copy written");
            Picked::File(PickedFile {
                path: self.copy.clone(),
                name: "My backup.json".to_owned(),
                copy: true,
            })
        } else {
            Picked::Cancelled
        };
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            done(answer);
        });
    }

    fn hint(&self) -> String {
        "Pick a data file.".to_owned()
    }
}

/// No display to keep on in this test.
#[derive(Debug)]
struct NoScreen;

impl fennecpace::screen::ScreenKeeper for NoScreen {
    fn keep_on(&self, _on: bool) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Start,
    Picked,
    Cancelled,
    PickedAgain,
    PickerOpen,
    Done,
}

#[test]
fn a_file_picked_later_is_checked_and_confirmed_and_a_cancel_says_nothing() {
    let dir = temp_dir();
    let mut source = Store::new(None);
    let exported = backup::export(
        &Settings::default(),
        &[],
        &[],
        source.runs(),
        UnixMillis(1_796_801_415_000),
    )
    .expect("exported");
    let copy = dir.join("import.json");
    let picker = Arc::new(LaterPicker {
        copy: copy.clone(),
        text: String::from_utf8(exported.bytes).expect("utf-8"),
        picks: Mutex::new(0),
    });

    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&dir.join("settings.json"))),
            features: None,
            exporter: None,
            import_from: Some(picker),
            screen: Some(Arc::new(NoScreen)),
            speaker: None,
            foot_pod: None,
            zone: None,
            transfer_address: None,
        },
    )
    .expect("controller");
    window.show().expect("shown");

    let stage = Rc::new(RefCell::new(Stage::Start));
    let seen = Rc::new(RefCell::new(Vec::<String>::new()));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let stage = Rc::clone(&stage);
        let seen = Rc::clone(&seen);
        let copy = copy.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(50),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let data = w.global::<YourData>();
                let mut current = stage.borrow_mut();
                let next = match *current {
                    Stage::Start if data.get_import_available() => {
                        data.invoke_import_data();
                        Some(Stage::Picked)
                    }
                    Stage::Picked if data.get_confirm_open() => {
                        // The Import row says what this platform's picker does.
                        seen.borrow_mut()
                            .push(format!("hint: {}", data.get_import_hint()));
                        seen.borrow_mut().push(format!(
                            "{} | {} | copy left: {}",
                            data.get_confirm_file(),
                            data.get_confirm_counts(),
                            copy.exists()
                        ));
                        data.invoke_cancel_import();
                        Some(Stage::Cancelled)
                    }
                    Stage::Cancelled if !data.get_confirm_open() && !data.get_busy() => {
                        data.invoke_import_data();
                        Some(Stage::PickedAgain)
                    }
                    Stage::PickedAgain if data.get_busy() => Some(Stage::PickerOpen),
                    Stage::PickerOpen if !data.get_busy() => {
                        seen.borrow_mut().push(format!(
                            "after cancel: open {}, message {:?}",
                            data.get_confirm_open(),
                            data.get_message().as_str()
                        ));
                        Some(Stage::Done)
                    }
                    _ => None,
                };
                if let Some(next) = next {
                    *current = next;
                }
                if *current == Stage::Done || started.elapsed() > LIMIT {
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }
    slint::run_event_loop_until_quit().expect("event loop");
    drop(timer);
    controller.shut_down();

    assert_eq!(*stage.borrow(), Stage::Done, "{:?}", seen.borrow());
    assert_eq!(
        *seen.borrow(),
        [
            "hint: Pick a data file.".to_owned(),
            "My backup.json | 0 workouts, 0 devices, 0 runs | copy left: false".to_owned(),
            "after cancel: open false, message \"\"".to_owned(),
        ]
    );
}
