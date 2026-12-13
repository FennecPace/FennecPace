//! Headless smoke test of the real `AppWindow`: the generated UI, the binding, the driver
//! thread and the simulated treadmill on a real-time clock, without a display.
//!
//! The Slint testing platform allows one event loop per process, so this file holds a single
//! test that walks a short free run: connect the simulator, open a free run, start the belt on
//! the simulator console, ask for 8.0 km/h, wait until the machine accepted it, stop, find the
//! run in the history and its summary on screen, and finish it. Then ask the window to close:
//! with no run open it closes.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::screen::ScreenKeeper;
use fennecpace::ui::{AppWindow, Connection, History, LinkState, Run, RunMode, SimConsole};
use fennecpace::{Options, attach};
use slint::{ComponentHandle, Model};

/// Generous: the simulated belt accelerates in real time.
const LIMIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Connect,
    InControl,
    FreeRunOpen,
    BeltRunning,
    SpeedAccepted,
    Stopped,
    Finished,
    CloseAsked,
    Done,
}

/// Records what the app asks of the display, instead of asking the desktop.
#[derive(Debug, Default)]
struct Screen(Mutex<Vec<bool>>);

impl ScreenKeeper for Screen {
    fn keep_on(&self, on: bool) -> Result<(), String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(on);
        Ok(())
    }
}

fn temp_settings() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir()
        .join(format!("fennecpace-smoke-{}-{nanos}", std::process::id()))
        .join("settings.json")
}

#[test]
fn free_run_with_the_simulator_in_the_real_window() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let settings = temp_settings();
    let screen = Arc::new(Screen::default());
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&settings)),
            features: Some("simulated-treadmill".to_owned()),
            exporter: None,
            import_from: None,
            screen: Some(Arc::clone(&screen) as Arc<dyn ScreenKeeper>),
            speaker: None,
            foot_pod: None,
            zone: None,
            transfer_address: None,
        },
    )
    .expect("controller");
    window.show().expect("shown");

    let stage = Rc::new(RefCell::new(Stage::Connect));
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let stage = Rc::clone(&stage);
        let log = Rc::clone(&log);
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let connection = w.global::<Connection>();
                let run = w.global::<Run>();
                let sim = w.global::<SimConsole>();
                let mut current = stage.borrow_mut();
                let next = match *current {
                    Stage::Connect if connection.get_simulator_enabled() => {
                        connection.invoke_connect_simulator();
                        Some(Stage::InControl)
                    }
                    Stage::InControl
                        if connection.get_link() == LinkState::InControl
                            && connection.get_capabilities().known
                            && sim.get_visible() =>
                    {
                        run.invoke_start_free_run();
                        Some(Stage::FreeRunOpen)
                    }
                    Stage::FreeRunOpen if run.get_mode() == RunMode::Free => {
                        sim.invoke_start_belt();
                        Some(Stage::BeltRunning)
                    }
                    Stage::BeltRunning if sim.get_running() && run.get_telemetry().live => {
                        run.invoke_request_speed(800);
                        Some(Stage::SpeedAccepted)
                    }
                    Stage::SpeedAccepted
                        if run.get_targets().speed == 800 && run.get_targets().speed_accepted =>
                    {
                        run.invoke_stop();
                        Some(Stage::Stopped)
                    }
                    Stage::Stopped
                        if run.get_mode() == RunMode::None
                            && run.get_finished().visible
                            && w.global::<History>().get_runs().row_count() == 1 =>
                    {
                        // The belt stands: the run is saved and its summary is up.
                        run.invoke_finish_run();
                        Some(Stage::Finished)
                    }
                    Stage::Finished
                        if !run.get_finished().visible
                            && w.global::<History>().get_runs().row_count() == 1 =>
                    {
                        // What the window manager's close button does. No run is open, so the
                        // model lets the window close; it answers through the view.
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
    // The flag came from the override and was not persisted; the caps were saved untouched.
    assert!(
        !std::fs::read_to_string(&settings)
            .unwrap_or_default()
            .contains("simulated-treadmill"),
        "the override must not be stored"
    );
    controller.shut_down();
    // The screen was kept on while the run was open and let go when it ended (the keeper's
    // thread may still be finishing: wait a bounded time).
    let deadline = Instant::now() + Duration::from_secs(5);
    while screen
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .len()
        < 2
        && Instant::now() < deadline
    {
        std::thread::yield_now();
    }
    assert_eq!(
        *screen.0.lock().unwrap_or_else(PoisonError::into_inner),
        [true, false]
    );
    if let Some(dir) = settings.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}
