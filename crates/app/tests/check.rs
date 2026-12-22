//! Headless smoke test of "Check my treadmill" in the real `AppWindow`: the generated UI, the
//! binding, the driver thread with its check task, and the simulator on a real-time clock.
//!
//! One test (the Slint testing platform allows one event loop per process): run the read-only
//! check of the simulator, read the verdict, export the report through the exporter the
//! platform would supply, run the control test to its end, and close the window.
//!
//! It runs in real time: the check listens for 20 s and the belt ramps at its own rate.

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

use fennecpace::export::ReportExporter;
use fennecpace::ui::{
    AppWindow, Check, CheckStage, CheckVerdict, Connection, History, Run, RunMode,
};
use fennecpace::{Options, attach};
use slint::{ComponentHandle, Model};

const LIMIT: Duration = Duration::from_secs(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Start,
    Checking,
    Declined,
    Exported,
    Confirm,
    Testing,
    TestDone,
    Closed,
    CloseAsked,
    Done,
}

/// Keeps what the app exports instead of writing a file.
#[derive(Debug, Default)]
struct Kept(Mutex<Vec<(String, String)>>);

impl ReportExporter for Kept {
    fn export(&self, file_name: &str, contents: &str) -> Result<String, String> {
        self.0
            .lock()
            .map_err(|e| e.to_string())?
            .push((file_name.to_owned(), contents.to_owned()));
        Ok(format!("Kept {file_name}"))
    }

    fn export_bytes(
        &self,
        _: fennecpace::export::FileKind,
        name: &str,
        bytes: &[u8],
        _mime: &str,
    ) -> Result<String, String> {
        self.export(name, &String::from_utf8_lossy(bytes))
    }
}

/// Leaves the desktop's display alone.
#[derive(Debug)]
struct NoScreen;

impl fennecpace::screen::ScreenKeeper for NoScreen {
    fn keep_on(&self, _on: bool) -> Result<(), String> {
        Ok(())
    }
}

fn temp_settings() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir()
        .join(format!("fennecpace-check-{}-{nanos}", std::process::id()))
        .join("settings.json")
}

#[test]
fn check_export_and_control_test_with_the_simulator_in_the_real_window() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let settings = temp_settings();
    let kept = Arc::new(Kept::default());
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&settings)),
            features: Some("simulated-treadmill,machine-check".to_owned()),
            exporter: Some(Arc::clone(&kept) as Arc<dyn ReportExporter>),
            import_from: None,
            screen: Some(Arc::new(NoScreen)),
            speaker: None,
            foot_pod: None,
            zone: None,
            scanner: None,
        },
    )
    .expect("controller");
    window.show().expect("shown");

    let stage = Rc::new(RefCell::new(Stage::Start));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let summary = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let stage = Rc::clone(&stage);
        let log = Rc::clone(&log);
        let summary = Rc::clone(&summary);
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let check = w.global::<Check>();
                let run = w.global::<Run>();
                let mut current = stage.borrow_mut();
                let next = match *current {
                    Stage::Start
                        if check.get_enabled()
                            && w.global::<Connection>().get_simulator_enabled() =>
                    {
                        check.invoke_check_device("simulator".into());
                        Some(Stage::Checking)
                    }
                    // The question comes by itself. "Not now" leaves the result of the reading.
                    Stage::Checking if check.get_stage() == CheckStage::TestConfirm => {
                        check.invoke_cancel_control_test();
                        Some(Stage::Declined)
                    }
                    Stage::Declined
                        if check.get_stage() == CheckStage::Result
                            && check.get_verdict() == CheckVerdict::ShouldWork
                            && check.get_can_test() =>
                    {
                        check.invoke_export_report();
                        Some(Stage::Exported)
                    }
                    Stage::Exported if check.get_export_ok() => {
                        check.invoke_start_control_test();
                        Some(Stage::Confirm)
                    }
                    // Nothing has moved yet: no run is open while the question is asked.
                    Stage::Confirm
                        if check.get_stage() == CheckStage::TestConfirm
                            && run.get_mode() == RunMode::None =>
                    {
                        check.invoke_confirm_control_test();
                        Some(Stage::Testing)
                    }
                    Stage::Testing
                        if check.get_stage() == CheckStage::Testing
                            && run.get_mode() == RunMode::Free =>
                    {
                        Some(Stage::TestDone)
                    }
                    Stage::TestDone
                        if check.get_stage() == CheckStage::Result
                            && check.get_test_done()
                            && run.get_mode() == RunMode::None =>
                    {
                        *summary.borrow_mut() = check
                            .get_test_summary()
                            .iter()
                            .take(3)
                            .map(|f| (f.key.to_string(), f.value.to_string()))
                            .collect();
                        check.invoke_export_report();
                        check.invoke_close();
                        Some(Stage::Closed)
                    }
                    Stage::Closed
                        if !check.get_open()
                            && w.global::<History>().get_runs().row_count() == 0 =>
                    {
                        w.window()
                            .dispatch_event(slint::platform::WindowEvent::CloseRequested);
                        Some(Stage::CloseAsked)
                    }
                    Stage::CloseAsked if !w.window().is_visible() => Some(Stage::Done),
                    _ => None,
                };
                if let Some(next) = next {
                    log.borrow_mut().push(format!(
                        "{:?} -> {next:?} at {:?}",
                        *current,
                        started.elapsed()
                    ));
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

    let reached = *stage.borrow();
    let log = log.borrow().join("\n");
    assert_eq!(
        reached,
        Stage::Done,
        "stopped at {reached:?}; steps:\n{log}"
    );
    let worked = |key: &str| (key.to_owned(), "Worked".to_owned());
    assert_eq!(
        *summary.borrow(),
        [
            worked("Speed control"),
            worked("Incline control"),
            worked("Stop from the app")
        ]
    );
    controller.shut_down();

    let kept = kept.0.lock().expect("kept reports");
    assert_eq!(
        kept.len(),
        2,
        "one report before the control test, one after"
    );
    let first: serde_json::Value = serde_json::from_str(&kept[0].1).expect("JSON");
    assert_eq!(first["app"]["verdict"], "should_work");
    assert_eq!(first["app"]["control_test"], serde_json::Value::Null);
    assert_eq!(first["selected_device"]["address"], "redacted");
    let second: serde_json::Value = serde_json::from_str(&kept[1].1).expect("JSON");
    assert_eq!(second["app"]["control_test"]["ended_by"], "completed");
    assert_eq!(second["app"]["verdict"], "works");
    assert!(kept[1].0.starts_with("fennecpace-check-") && kept[1].0.ends_with(".json"));
    if let Some(dir) = settings.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}
