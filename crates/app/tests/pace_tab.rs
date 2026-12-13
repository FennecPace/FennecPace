//! The Pace tab of Settings, end to end: the real `AppWindow`, binding and driver thread,
//! headless, at a phone width and a desktop width. The tab stands between Heart rate and
//! Treadmill; a zone is opened, its fast end stepped and its name typed; a threshold pace is
//! set, its suggestion opened and left (nothing changes), opened again and taken (the built-in
//! ranges change, the name the user gave stays).
//!
//! Elements are found by their accessible names. The Slint testing platform allows one event
//! loop per process: one test in this file.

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

use fennecpace::ui::{AppWindow, Nav, PaceAction, PaceZoneRow, Page, Settings};
use fennecpace::{Options, attach};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle, LogicalSize, Model};

const LIMIT: Duration = Duration::from_secs(120);
/// A phone and a desktop window, tall enough to hold the whole tab unscrolled: only elements
/// inside the window are found.
const SIZES: [(f32, f32); 2] = [(360.0, 3000.0), (1024.0, 3000.0)];
const TEMPO: usize = 3;
const INTERVAL: usize = 5;
const NEW_NAME: &str = "Comfortably hard";

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-pace-tab-{}-{nanos}",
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

fn find(window: &AppWindow, label: &str, role: AccessibleRole) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(window, label)
        .find(|e| e.accessible_role() == Some(role) && e.size().width > 0.0)
}

fn button(window: &AppWindow, label: &str) -> Option<ElementHandle> {
    find(window, label, AccessibleRole::Button)
}

fn press(window: &AppWindow, label: &str, notes: &mut Vec<String>) {
    match button(window, label) {
        Some(b) => b.invoke_accessible_default_action(),
        None => notes.push(format!("no button {label:?}")),
    }
}

fn zone(window: &AppWindow, index: usize) -> PaceZoneRow {
    window
        .global::<Settings>()
        .get_pace_zones()
        .row_data(index)
        .unwrap_or_default()
}

fn width(window: &AppWindow) -> f32 {
    window
        .window()
        .size()
        .to_logical(window.window().scale_factor())
        .width
}

/// Whether the element lies inside the window's width.
fn inside(window: &AppWindow, label: &str, notes: &mut Vec<String>) {
    let Some(b) = button(window, label) else {
        notes.push(format!("no button {label:?}"));
        return;
    };
    let (left, right) = (
        b.absolute_position().x,
        b.absolute_position().x + b.size().width,
    );
    if left < 0.0 || right > width(window) + 0.5 {
        notes.push(format!("{label:?} runs from {left} to {right}"));
    }
}

/// One step: what is done, and what must hold before the next one.
struct Step {
    name: &'static str,
    act: fn(&AppWindow, &mut Vec<String>),
    ready: fn(&AppWindow) -> bool,
}

const STEPS: [Step; 9] = [
    Step {
        name: "open the tab as a fresh install has it",
        act: |w, _| {
            let settings = w.global::<Settings>();
            settings.set_pace_edit(-1);
            settings.set_pace_suggest_open(false);
            for i in 0..8 {
                settings.invoke_pace_zone(PaceAction::Reset, i, 0, "".into());
            }
            settings.invoke_pace_zone(PaceAction::ThresholdPaceClear, 0, 0, "".into());
            w.global::<Nav>().set_page(Page::Settings);
            settings.set_page_tab(6);
        },
        ready: |w| {
            let settings = w.global::<Settings>();
            settings.get_pace_zones_on()
                && settings.get_pace_zones().row_count() == 8
                && !zone(w, TEMPO).can_reset
                && zone(w, TEMPO).name == "Tempo"
                && settings.get_threshold_pace().is_empty()
                && button(w, "Edit zone Tempo").is_some()
        },
    },
    Step {
        name: "the tab stands after Heart rate; open the Tempo zone",
        act: |w, notes| {
            let x =
                |label: &str| find(w, label, AccessibleRole::Tab).map(|t| t.absolute_position().x);
            match (x("Heart rate"), x("Pace"), x("Treadmill")) {
                (Some(before), Some(pace), Some(after)) if before < pace && pace < after => {}
                other => notes.push(format!("tab order: {other:?}")),
            }
            if button(w, "Suggest zones").is_some_and(|b| b.accessible_enabled() != Some(false)) {
                notes.push("Suggest zones is on without a threshold pace".to_owned());
            }
            press(w, "Edit zone Tempo", notes);
        },
        ready: |w| find(w, "Zone name", AccessibleRole::TextInput).is_some(),
    },
    Step {
        name: "step the fast end",
        act: |w, notes| {
            inside(w, "Done", notes);
            inside(w, "Reset", notes);
            inside(w, "Increase Slow end of the zone", notes);
            press(w, "Decrease Fast end of the zone", notes);
        },
        ready: |w| zone(w, TEMPO).fast == "5:55" && zone(w, TEMPO).can_reset,
    },
    Step {
        name: "type a name and close the sheet",
        act: |w, notes| {
            match find(w, "Zone name", AccessibleRole::TextInput) {
                Some(field) => field.set_accessible_value(NEW_NAME),
                None => notes.push("no name field".to_owned()),
            }
            press(w, "Done", notes);
        },
        ready: |w| {
            zone(w, TEMPO).name == NEW_NAME
                && w.global::<Settings>().get_pace_edit() < 0
                && find(w, "Zone name", AccessibleRole::TextInput).is_none()
        },
    },
    Step {
        name: "set a threshold pace with the stepper",
        act: |w, notes| {
            if button(w, "Edit zone Comfortably hard").is_none() {
                notes.push("the list does not show the new name".to_owned());
            }
            press(w, "Increase Threshold pace", notes);
        },
        ready: |w| {
            w.global::<Settings>().get_threshold_pace() == "7:00"
                && !zone(w, INTERVAL).suggested.is_empty()
        },
    },
    Step {
        name: "open the suggestion",
        act: |w, notes| press(w, "Suggest zones", notes),
        ready: |w| button(w, "Apply").is_some(),
    },
    Step {
        name: "leave it: nothing changes",
        act: |w, notes| {
            inside(w, "Apply", notes);
            inside(w, "Cancel", notes);
            press(w, "Cancel", notes);
        },
        ready: |w| button(w, "Apply").is_none() && !w.global::<Settings>().get_pace_suggest_open(),
    },
    Step {
        name: "open it again",
        act: |w, notes| {
            let interval = zone(w, INTERVAL);
            if interval.range != "5:45–5:30 /km" || !interval.changes {
                notes.push(format!(
                    "changed without a confirmation: {}",
                    interval.range
                ));
            }
            // The value is being typed when the sheet is asked for.
            match find(w, "Threshold pace", AccessibleRole::Spinbox) {
                Some(value) => {
                    value.invoke_accessible_default_action();
                    if value.accessible_value().as_deref() != Some("7:00") {
                        notes.push("the threshold pace did not open for typing".to_owned());
                    }
                }
                None => notes.push("no threshold pace value".to_owned()),
            }
            press(w, "Suggest zones", notes);
        },
        ready: |w| button(w, "Apply").is_some(),
    },
    Step {
        name: "the sheet closed the open field; take it",
        act: |w, notes| {
            let value = find(w, "Threshold pace", AccessibleRole::Spinbox)
                .and_then(|v| v.accessible_value());
            if value.as_deref() != Some("7:00 /km") {
                notes.push(format!(
                    "the field is still open under the sheet: {value:?}"
                ));
            }
            press(w, "Apply", notes);
        },
        ready: |w| {
            let interval = zone(w, INTERVAL);
            button(w, "Apply").is_none()
                && !interval.changes
                && interval.range == format!("{} /km", interval.suggested)
                // 7:00 at 106 to 115 % of its speed.
                && interval.range == "6:36–6:05 /km"
                // The name the user gave stays; the range is the suggested one.
                && zone(w, TEMPO).name == NEW_NAME
                && !zone(w, TEMPO).changes
        },
    },
];

struct Walk {
    size: usize,
    step: usize,
    /// Ticks since the step's action; -1: not done yet.
    waited: i32,
    done: bool,
    notes: Vec<String>,
}

#[test]
fn a_zone_is_edited_and_a_suggestion_is_taken_only_when_confirmed() {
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
            transfer_address: None,
        },
    )
    .expect("controller");
    window
        .window()
        .set_size(LogicalSize::new(SIZES[0].0, SIZES[0].1));
    window.show().expect("shown");

    let walk = Rc::new(RefCell::new(Walk {
        size: 0,
        step: 0,
        waited: -1,
        done: false,
        notes: Vec::new(),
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
                    let step = &STEPS[walk.step];
                    if walk.waited < 0 {
                        if walk.step == 0 {
                            let (width, height) = SIZES[walk.size];
                            w.window().set_size(LogicalSize::new(width, height));
                        }
                        let mut notes = Vec::new();
                        (step.act)(&w, &mut notes);
                        let at = format!("{} {}", SIZES[walk.size].0, step.name);
                        walk.notes
                            .extend(notes.into_iter().map(|n| format!("{at}: {n}")));
                        walk.waited = 0;
                    }
                    walk.waited += 1;
                    if walk.waited > 3 && (step.ready)(&w) {
                        walk.waited = -1;
                        walk.step += 1;
                        if walk.step == STEPS.len() {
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
    drop(timer);
    controller.shut_down();
    let _ = std::fs::remove_dir_all(&dir);

    let walk = walk.borrow();
    assert!(
        walk.done,
        "stuck at width {} in {:?}; notes: {:?}",
        SIZES[walk.size.min(SIZES.len() - 1)].0,
        STEPS[walk.step].name,
        walk.notes
    );
    assert!(walk.notes.is_empty(), "{}", walk.notes.join("\n"));
}
