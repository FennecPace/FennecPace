//! No page makes the window's content taller than the window: the real `AppWindow`, binding and
//! driver thread, headless. On every page of the desktop layout, at a large, a common and a low
//! window, the sidebar ends at the window's bottom edge.
//!
//! The pages stand beside the sidebar in one row, so a page with a minimum height above the
//! window's stretched the row and pushed the sidebar's status card out of the window. History
//! did that on a wide window with a run that has a plan, many laps and heart-rate zones.
//!
//! Elements are found by their type names, which debug builds carry (see `build.rs`).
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

use fennecpace::ui::{
    AppWindow, ChartPoint, History, Lap, Nav, Page, ProfileBar, RunDetail, RunSummary, ZoneTime,
};
use fennecpace::{Options, attach};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalSize, ModelRc};

const LIMIT: Duration = Duration::from_secs(120);
/// Window sizes (logical px): History in its wide form (twice) and in its column form.
const SIZES: [(f32, f32); 3] = [(2560.0, 1360.0), (2560.0, 800.0), (1440.0, 700.0)];
const PAGES: [Page; 4] = [Page::Devices, Page::Workouts, Page::History, Page::Settings];
/// Rounding of the layout.
const SLACK: f32 = 0.5;

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-pages-fit-{}-{nanos}",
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

/// A saved run with everything History can show of one.
fn show_full_run(window: &AppWindow) {
    let history = window.global::<History>();
    history.set_runs(ModelRc::from([RunSummary {
        id: "r1".into(),
        name: "Hills".into(),
        ..RunSummary::default()
    }]));
    history.set_detail(RunDetail {
        title: "Hills".into(),
        max_hr: 170,
        max_speed: 1200,
        laps: ModelRc::from([1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(|number| Lap {
            number,
            ..Lap::default()
        })),
        chart: ModelRc::from([0, 60, 120].map(|t_s| ChartPoint {
            t_s,
            speed: 1000,
            ..ChartPoint::default()
        })),
        zone_times: ModelRc::from([1, 2, 3, 4, 5].map(|number| ZoneTime {
            number,
            ..ZoneTime::default()
        })),
        plan: ModelRc::from([ProfileBar {
            weight: 60,
            speed: 1000,
            ..ProfileBar::default()
        }]),
        plan_peak: 1000,
        ..RunDetail::default()
    });
}

#[test]
fn the_sidebar_ends_at_the_bottom_of_the_window_on_every_page() {
    let dir = temp_dir();
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&dir.join("settings.json"))),
            features: None,
            exporter: None,
            import_from: None,
            screen: Some(Arc::new(NoScreen)),
            speaker: None,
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

    // One result per size and page, taken a few ticks after the change.
    let results = Rc::new(RefCell::new(Vec::<(String, f32, f32)>::new()));
    let started = Instant::now();
    let timer = slint::Timer::default();
    {
        let weak = window.as_weak();
        let results = Rc::clone(&results);
        let mut ticks = 0;
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(30),
            move || {
                let Some(w) = weak.upgrade() else { return };
                let mut results = results.borrow_mut();
                let at = results.len();
                if at == SIZES.len() * PAGES.len() || started.elapsed() > LIMIT {
                    let _ = slint::quit_event_loop();
                    return;
                }
                let (width, height) = SIZES[at / PAGES.len()];
                let page = PAGES[at % PAGES.len()];
                w.window().set_size(LogicalSize::new(width, height));
                w.global::<Nav>().set_page(page);
                show_full_run(&w);
                ticks += 1;
                if ticks < 5 {
                    return;
                }
                let Some(sidebar) = ElementHandle::find_by_element_type_name(&w, "Sidebar").next()
                else {
                    return;
                };
                let bottom = sidebar.absolute_position().y + sidebar.size().height;
                results.push((format!("{width} x {height}, {page:?}"), bottom, height));
                ticks = 0;
            },
        );
    }
    slint::run_event_loop_until_quit().expect("event loop");
    drop(timer);
    controller.shut_down();
    let _ = std::fs::remove_dir_all(&dir);

    let results = results.borrow();
    assert_eq!(results.len(), SIZES.len() * PAGES.len(), "{results:#?}");
    let off: Vec<_> = results
        .iter()
        .filter(|(_, bottom, height)| (bottom - height).abs() > SLACK)
        .collect();
    assert!(off.is_empty(), "sidebar bottom, window height: {off:#?}");
}
