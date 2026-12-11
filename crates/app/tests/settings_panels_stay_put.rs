//! Settings keeps every panel in its place whatever is switched: the real `AppWindow`, binding
//! and driver thread, headless. At desktop widths (two and three columns) switching the
//! heart-rate zones off and on moves no panel: Heart rate is the last panel of its column and
//! only its own body folds. Opening the Experimental section moves only Developer, under it. In
//! one column (a phone, a narrow window) only the panels below Heart rate move. Every panel
//! is there in every state.
//!
//! Elements are found by their ids, which debug builds carry (see `build.rs`). The Slint
//! testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::ui::{AppWindow, Nav, Page, SettingOption, Settings};
use fennecpace::{Options, attach};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalSize};

const LIMIT: Duration = Duration::from_secs(60);
/// Window sizes (logical px): a phone, and three desktop windows. Tall enough to hold the
/// whole page unscrolled: only elements inside the window are found. The layout depends on
/// the width only (columns, density zoom).
const SIZES: [(f32, f32); 4] = [
    (360.0, 9000.0),
    (1024.0, 9000.0),
    (1536.0, 9000.0),
    (2560.0, 9000.0),
];
/// The panels in reading order, by id in `SettingsPage`.
const PANELS: [&str; 9] = [
    "belt",
    "display",
    "laps",
    "cues",
    "heart",
    "your-data",
    "troubleshooting",
    "experimental",
    "developer",
];
const HEART: usize = 4;
const EXPERIMENTAL: usize = 7;
/// Rounding of the layout.
const SLACK: f32 = 0.5;

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-settings-panels-{}-{nanos}",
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

/// Top-left corner and height of each panel; `None` until all are laid out.
type Layout = Vec<(f32, f32, f32)>;

fn measure(window: &AppWindow) -> Option<Layout> {
    PANELS
        .iter()
        .map(|id| {
            let panel =
                ElementHandle::find_by_element_id(window, &format!("SettingsPage::{id}")).next()?;
            let at = panel.absolute_position();
            let size = panel.size();
            (size.width > 0.0 && size.height > 0.0).then_some((at.x, at.y, size.height))
        })
        .collect()
}

/// The states measured per size, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    ZonesOn,
    ZonesOff,
    ExperimentalOpen,
}

const STATES: [State; 3] = [State::ZonesOn, State::ZonesOff, State::ExperimentalOpen];

fn enter(window: &AppWindow, state: State) {
    let settings = window.global::<Settings>();
    match state {
        State::ZonesOn => {
            settings.set_experimental_open(false);
            settings.invoke_set_option(SettingOption::HeartRateZones, true);
        }
        State::ZonesOff => settings.invoke_set_option(SettingOption::HeartRateZones, false),
        State::ExperimentalOpen => {
            settings.invoke_set_option(SettingOption::HeartRateZones, true);
            settings.set_experimental_open(true);
        }
    }
}

struct Walk {
    step: usize,
    /// Ticks waited since the step was entered; measured after a few, so the model's view
    /// has come back through the driver.
    waited: u32,
    done: bool,
    /// Per size, per state.
    layouts: Vec<Vec<Layout>>,
}

fn same(a: (f32, f32, f32), b: (f32, f32, f32)) -> bool {
    (a.0 - b.0).abs() <= SLACK && (a.1 - b.1).abs() <= SLACK
}

#[test]
fn settings_panels_stay_in_place_whatever_is_switched() {
    let dir = temp_dir();
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let controller = attach(
        &window,
        Options {
            settings_path: Some(dir.join("settings.json")),
            features: None,
            exporter: None,
            import_from: None,
            screen: Some(Arc::new(NoScreen)),
            speaker: None,
            foot_pod: None,
        },
    )
    .expect("controller");
    window
        .window()
        .set_size(LogicalSize::new(SIZES[0].0, SIZES[0].1));
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Settings);

    let walk = Rc::new(RefCell::new(Walk {
        step: 0,
        waited: 0,
        done: false,
        layouts: vec![Vec::new(); SIZES.len()],
    }));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let walk = Rc::clone(&walk);
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(30),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let mut walk = walk.borrow_mut();
                if !walk.done {
                    let size = walk.step / STATES.len();
                    let state = STATES[walk.step % STATES.len()];
                    if walk.waited == 0 {
                        let (width, height) = SIZES[size];
                        w.window().set_size(LogicalSize::new(width, height));
                        enter(&w, state);
                    }
                    walk.waited += 1;
                    if walk.waited > 5
                        && let Some(layout) = measure(&w)
                    {
                        walk.layouts[size].push(layout);
                        walk.step += 1;
                        walk.waited = 0;
                        walk.done = walk.step == SIZES.len() * STATES.len();
                    }
                }
                if walk.done || started.elapsed() > LIMIT {
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }
    slint::run_event_loop_until_quit().expect("event loop");
    drop(timer);
    controller.shut_down();
    let _ = std::fs::remove_dir_all(&dir);

    let walk = walk.borrow();
    assert!(walk.done, "stuck at step {}", walk.step);
    let mut failed = Vec::new();
    for (size, layouts) in walk.layouts.iter().enumerate() {
        let (on, off, open) = (&layouts[0], &layouts[1], &layouts[2]);
        let width = SIZES[size].0;
        let column = |i: usize| on[i].0;
        let one_column = PANELS
            .iter()
            .enumerate()
            .all(|(i, _)| column(i) == column(0));
        assert!(
            off[HEART].2 < on[HEART].2,
            "{width}: the zone editor folds inside Heart rate"
        );
        for i in 0..PANELS.len() {
            // Zones off: in one column the panels below Heart rate move up; nothing else moves.
            let may_move = one_column && i > HEART;
            if !may_move && !same(on[i], off[i]) {
                failed.push(format!(
                    "{width}: {} moved with the zones: {:?} -> {:?}",
                    PANELS[i], on[i], off[i]
                ));
            }
            // Experimental open: only what is below it in its column moves.
            let below = i > EXPERIMENTAL && column(i) == column(EXPERIMENTAL);
            if !below && !same(on[i], open[i]) {
                failed.push(format!(
                    "{width}: {} moved with Experimental: {:?} -> {:?}",
                    PANELS[i], on[i], open[i]
                ));
            }
            // The order in a column never changes.
            for j in 0..i {
                if column(j) == column(i) && on[j].1 >= on[i].1 {
                    failed.push(format!("{width}: {} is not above {}", PANELS[j], PANELS[i]));
                }
            }
        }
        println!("{width}: zones on {on:?}");
        println!("{width}: zones off {off:?}");
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
