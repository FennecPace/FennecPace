//! The Watch card of the Devices page ("Send speed to a watch", feature `foot-pod`) is as tall as
//! its wrapped text on a phone: the real `AppWindow`, binding and driver thread, headless. At 320,
//! 360 and 412 px wide (phone layout) the subtitle lies inside the card and the status line under
//! the card starts below it.
//!
//! The card is a kit `ListRow` in an `if`. Its subtitle wraps to several lines beside the switch;
//! the row was once measured as if the text had the whole row to itself (icon and switch columns
//! included), so it was a line short and the last line hung over the status line.
//!
//! Elements are found by their type names and labels, which debug builds carry (see `build.rs`).
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::foot_pod::{FootPodLink, PodReport};
use fennecpace::ui::{AppWindow, Nav, Page};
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

/// A platform with a foot pod, so the card shows its long subtitle. Never started here (the
/// switch stays off).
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

/// The card, its subtitle and the status line under it, measured. `None` until all are there.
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
    let status = ElementHandle::find_by_element_type_name(window, "WatchStatus")
        .next()?
        .query_descendants()
        .match_type_name("StatusLine")
        .find_first()?;

    let (card_top, card_bottom) = span(&card);
    let (sub_top, sub_bottom) = span(&subtitle);
    let card_left = card.absolute_position().x;
    let card_right = card_left + card.size().width;
    let sub_left = subtitle.absolute_position().x;
    let sub_right = sub_left + subtitle.size().width;
    let (status_top, _) = span(&status);
    let at = format!(
        "{width}: card {card_top}..{card_bottom} x {card_left}..{card_right}, subtitle \
         {sub_top}..{sub_bottom} x {sub_left}..{sub_right}, status line from {status_top}"
    );

    let inside = sub_top + SLACK >= card_top
        && sub_bottom <= card_bottom + SLACK
        && sub_left + SLACK >= card_left
        && sub_right <= card_right + SLACK;
    let below = status_top + SLACK >= card_bottom;
    // More than one line at every width: the case the card has to grow for.
    let lines = subtitle.size().height > 1.5 * 16.0;
    Some(if inside && below && lines {
        Ok(at)
    } else {
        Err(format!(
            "{at} (inside {inside}, status below {below}, wrapped {lines})"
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
            settings_path: Some(dir.join("settings.json")),
            features: Some("foot-pod".to_owned()),
            exporter: None,
            import_from: None,
            screen: Some(Arc::new(NoScreen)),
            speaker: None,
            foot_pod: Some(Arc::new(IdlePod)),
        },
    )
    .expect("controller");
    window
        .window()
        .set_size(LogicalSize::new(WIDTHS[0], HEIGHT));
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Devices);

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
