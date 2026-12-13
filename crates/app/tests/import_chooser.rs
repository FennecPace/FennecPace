//! Headless test of the desktop's import chooser: the real window, binding and driver thread.
//! The system's file dialog cannot be opened, so "Import" lists the data files of the folder
//! in the app's own chooser sheet instead; choosing one checks it and opens the same
//! confirmation as any picked file; cancelling the chooser says nothing.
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
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::backup::pick::{Picked, SystemDialog};
use fennecpace::model::settings::Settings;
use fennecpace::persist::Store;
use fennecpace::ui::{AppWindow, YourData};
use fennecpace::{Options, attach, backup};
use fennecpace_core::session::UnixMillis;
use slint::{ComponentHandle, Model};

const LIMIT: Duration = Duration::from_secs(30);

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-import-chooser-{}-{nanos}",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Start,
    Listed,
    Confirming,
    Cancelled,
    ListedAgain,
    Done,
}

#[test]
fn a_file_chosen_in_the_list_is_checked_and_a_cancelled_list_says_nothing() {
    let dir = temp_dir();
    let folder = dir.join("Documents");
    std::fs::create_dir_all(&folder).expect("folder");
    let mut source = Store::new(None);
    let exported = backup::export(
        &Settings::default(),
        &[],
        &[],
        source.runs(),
        UnixMillis(1_796_801_415_000),
    )
    .expect("exported");
    let file = folder.join("fennecpace-data-20261209-083015.json");
    std::fs::write(&file, &exported.bytes).expect("written");
    // No portal, no dialog: the chooser stands in.
    let picker = SystemDialog::with_dialog(vec![folder.clone()], || {
        Picked::Unavailable("no portal".to_owned())
    })
    .expect("a folder");

    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&dir.join("settings.json"))),
            features: None,
            exporter: None,
            import_from: Some(Arc::new(picker)),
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
                        Some(Stage::Listed)
                    }
                    Stage::Listed if data.get_choose_open() => {
                        let rows = data.get_choose_files();
                        seen.borrow_mut().push(format!(
                            "rows {}: {}",
                            rows.row_count(),
                            rows.row_data(0)
                                .map(|r| r.name.to_string())
                                .unwrap_or_default()
                        ));
                        data.invoke_choose_import(0);
                        Some(Stage::Confirming)
                    }
                    Stage::Confirming if data.get_confirm_open() => {
                        seen.borrow_mut().push(format!(
                            "chooser open {} | {}",
                            data.get_choose_open(),
                            data.get_confirm_counts()
                        ));
                        data.invoke_cancel_import();
                        Some(Stage::Cancelled)
                    }
                    Stage::Cancelled if !data.get_confirm_open() && !data.get_busy() => {
                        data.invoke_import_data();
                        Some(Stage::ListedAgain)
                    }
                    Stage::ListedAgain if data.get_choose_open() => {
                        data.invoke_cancel_import_choice();
                        Some(Stage::Done)
                    }
                    _ => None,
                };
                if let Some(next) = next {
                    *current = next;
                }
                if (*current == Stage::Done && !data.get_choose_open()) || started.elapsed() > LIMIT
                {
                    seen.borrow_mut().push(format!(
                        "end: busy {}, message {:?}",
                        data.get_busy(),
                        data.get_message().as_str()
                    ));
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
            "rows 1: fennecpace-data-20261209-083015.json".to_owned(),
            "chooser open false | 0 workouts, 0 devices, 0 runs".to_owned(),
            "end: busy false, message \"\"".to_owned(),
        ]
    );
    // The chosen file is read, never moved or removed.
    assert!(file.exists());
}
