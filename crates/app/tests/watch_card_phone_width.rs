//! The Watch card of the Devices page ("Send speed to a watch", feature `foot-pod`) is as tall as
//! its wrapped text on a phone: the real `AppWindow`, binding and driver thread, headless. With
//! the switch on, at 320, 360 and 412 px wide (phone layout) the subtitle and the lines under the
//! row (how to set up the watch, who can see the data; wrapped on the narrower phones) lie inside
//! the card, and the panel after the list starts below the card.
//!
//! The card is a kit `ListRow` in an `if`. Wrapped text in such a row was once measured as if it
//! had the whole row to itself (icon and switch columns included), so the row was a line short
//! and the last line hung over what came next.
//!
//! Elements are found by their type names and labels, which debug builds carry (see `build.rs`).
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

use fennecpace::foot_pod::{FootPodLink, PodReport};
use fennecpace::ui::{AppWindow, Connection, Nav, Page};
use fennecpace::{Options, attach};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalSize};

const LIMIT: Duration = Duration::from_secs(60);
/// Phone widths (logical px): a narrow phone, a small one and a common one.
const WIDTHS: [f32; 3] = [320.0, 360.0, 412.0];
const HEIGHT: f32 = 900.0;
/// Rounding of the layout.
const SLACK: f32 = 0.5;

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-watch-card-{}-{nanos}",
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

/// A platform with a foot pod, so the switch can be used. Started when the switch goes on; it
/// never reports, so the card waits for a treadmill.
#[derive(Debug)]
struct IdlePod;

impl FootPodLink for IdlePod {
    fn available(&self) -> bool {
        true
    }

    fn start(&self, _report: PodReport) -> Result<(), String> {
        Ok(())
    }

    fn stop(&self) -> Result<(), String> {
        Ok(())
    }

    fn send(&self, _measurement: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

/// Top and bottom edge of an element.
fn span(e: &ElementHandle) -> (f32, f32) {
    let y = e.absolute_position().y;
    (y, y + e.size().height)
}

/// The lines under the card's row while the switch is on (no platform reason).
const DETAIL: &str =
    "On the watch, add an indoor foot pod.\nNearby devices see your speed and distance.";

/// Whether `inner` lies inside `outer`.
fn inside(inner: &ElementHandle, outer: &ElementHandle) -> bool {
    let (top, bottom) = span(inner);
    let (outer_top, outer_bottom) = span(outer);
    let left = inner.absolute_position().x;
    let outer_left = outer.absolute_position().x;
    top + SLACK >= outer_top
        && bottom <= outer_bottom + SLACK
        && left + SLACK >= outer_left
        && left + inner.size().width <= outer_left + outer.size().width + SLACK
}

/// The card, its subtitle, the lines under its row and the panel after the list, measured.
/// `None` until all are there.
fn measure(window: &AppWindow, width: f32) -> Option<Result<String, String>> {
    let card = ElementHandle::find_by_element_type_name(window, "WatchCard").next()?;
    let subtitle_text = card.accessible_description()?;
    if subtitle_text.is_empty() || card.size().width <= 0.0 {
        return None;
    }
    let subtitle = card
        .query_descendants()
        .match_accessible_label(subtitle_text.as_str())
        .find_first()?;
    let detail = card
        .query_descendants()
        .match_accessible_label(DETAIL)
        .find_first()?;
    let next = ElementHandle::find_by_element_id(window, "DevicesPage::phone-treadmill").next()?;

    let (card_top, card_bottom) = span(&card);
    let (detail_top, detail_bottom) = span(&detail);
    let (next_top, _) = span(&next);
    let at = format!(
        "{width}: card {card_top}..{card_bottom}, lines under the row \
         {detail_top}..{detail_bottom}, next panel from {next_top}"
    );

    let held = inside(&subtitle, &card) && inside(&detail, &card);
    let below = next_top + SLACK >= card_bottom;
    // More than one line (two at least, more where they wrap): the case the card grows for.
    let lines = detail.size().height > 1.5 * 16.0;
    Some(if held && below && lines {
        Ok(at)
    } else {
        Err(format!(
            "{at} (inside {held}, next panel below {below}, wrapped {lines})"
        ))
    })
}

struct Walk {
    width: usize,
    /// Set the size and wait a tick before measuring.
    resized: bool,
    done: bool,
    results: Vec<Result<String, String>>,
}

#[test]
fn the_watch_card_holds_its_subtitle_on_a_phone() {
    let dir = temp_dir();
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    let controller = attach(
        &window,
        Options {
            settings_path: Some(support::agreed(&dir.join("settings.json"))),
            features: Some("foot-pod".to_owned()),
            exporter: None,
            import_from: None,
            screen: Some(Arc::new(NoScreen)),
            speaker: None,
            foot_pod: Some(Arc::new(IdlePod)),
            zone: None,
            transfer_address: None,
        },
    )
    .expect("controller");
    window
        .window()
        .set_size(LogicalSize::new(WIDTHS[0], HEIGHT));
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Devices);
    window.global::<Connection>().invoke_set_watch(true);

    let walk = Rc::new(RefCell::new(Walk {
        width: 0,
        resized: false,
        done: false,
        results: Vec::new(),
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
                    let width = WIDTHS[walk.width];
                    if walk.resized {
                        if let Some(result) = measure(&w, width) {
                            walk.results.push(result);
                            walk.width += 1;
                            walk.resized = false;
                            walk.done = walk.width == WIDTHS.len();
                        }
                    } else {
                        w.window().set_size(LogicalSize::new(width, HEIGHT));
                        walk.resized = true;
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
    assert!(
        walk.done,
        "stuck at width {} (the Watch card never showed)",
        walk.width
    );
    let failed: Vec<&String> = walk
        .results
        .iter()
        .filter_map(|r| r.as_ref().err())
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
    assert_eq!(walk.results.len(), WIDTHS.len());
}
