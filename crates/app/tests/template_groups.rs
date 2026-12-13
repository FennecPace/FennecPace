//! The workout library lists the templates in their groups: the real `AppWindow`, binding and
//! driver thread, headless, at a phone width and two desktop widths. Each group has one
//! heading, in the fixed order, above its own templates and below the group before; every
//! template card says what the session is; nothing reaches past the window's right edge; and
//! hiding the templates takes the headings away again.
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

use fennecpace::ui::{AppWindow, Nav, Page, Workouts};
use fennecpace::{Options, attach};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementRoot};
use slint::{ComponentHandle, LogicalSize, Model};

const LIMIT: Duration = Duration::from_secs(120);
/// Tall enough to hold the whole list unscrolled: only elements inside the window are found.
const SIZES: [(f32, f32); 3] = [(360.0, 6000.0), (1024.0, 6000.0), (1536.0, 6000.0)];
const GROUPS: [&str; 7] = [
    "Intervals",
    "Tempo",
    "Hills",
    "Sprints",
    "Fartlek",
    "Easy",
    "Long run",
];
const SLACK: f32 = 0.5;

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-template-groups-{}-{nanos}",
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

/// Top edges of the shown headings named `label`.
fn headings(window: &AppWindow, label: &str) -> Vec<f32> {
    ElementHandle::find_by_accessible_label(window, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Text) && e.size().height > 0.0)
        .map(|e| e.absolute_position().y)
        .collect()
}

/// Top and right edge of the card of the template `name`.
fn card(window: &AppWindow, name: &str) -> Option<(f32, f32)> {
    ElementHandle::find_by_accessible_label(window, name)
        .filter(|e| e.size().height > 0.0)
        .map(|e| {
            let at = e.absolute_position();
            (at.y, at.x + e.size().width)
        })
        .next()
}

/// What is wrong with the grouped list at this width; empty when all is right.
fn check(window: &AppWindow, width: f32) -> Vec<String> {
    let mut notes = Vec::new();
    let templates: Vec<_> = window
        .global::<Workouts>()
        .get_workouts()
        .iter()
        .filter(|w| w.builtin)
        .collect();
    let mut floor = 0.0_f32;
    for group in GROUPS {
        let tops = headings(window, group);
        let [top] = tops[..] else {
            notes.push(format!("{width}: {} headings {group:?}", tops.len()));
            continue;
        };
        if top < floor {
            notes.push(format!(
                "{width}: heading {group:?} at {top}, above {floor}"
            ));
        }
        floor = top;
        let members: Vec<_> = templates.iter().filter(|t| t.group == group).collect();
        if members.is_empty() {
            notes.push(format!("{width}: no template in {group:?}"));
        }
        for t in members {
            if t.description.is_empty() {
                notes.push(format!("{width}: {:?} has no description", t.name));
            }
            if ElementHandle::find_by_accessible_label(window, &t.description)
                .next()
                .is_none()
                && !shows_text(window, &t.description)
            {
                notes.push(format!(
                    "{width}: {:?} does not show its description",
                    t.name
                ));
            }
            match card(window, &t.name) {
                Some((y, right)) => {
                    if y < floor {
                        notes.push(format!("{width}: {:?} at {y}, above {floor}", t.name));
                    }
                    if right > width + SLACK {
                        notes.push(format!("{width}: {:?} right edge {right}", t.name));
                    }
                    floor = y;
                }
                None => notes.push(format!("{width}: no card {:?}", t.name)),
            }
        }
    }
    notes
}

/// Whether some shown text element holds `text`.
fn shows_text(window: &AppWindow, text: &str) -> bool {
    let mut found = false;
    window.root_element().visit_descendants(|e| {
        if e.accessible_label().is_some_and(|l| l.contains(text))
            || e.accessible_description().is_some_and(|d| d.contains(text))
        {
            found = true;
            return std::ops::ControlFlow::Break(());
        }
        std::ops::ControlFlow::Continue(())
    });
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Show,
    Shown,
    Hidden,
    Done,
}

struct Walk {
    size: usize,
    step: Step,
    waited: u32,
    notes: Vec<String>,
    checked: usize,
}

#[test]
fn templates_are_listed_under_their_group_headings() {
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
    window.global::<Nav>().set_page(Page::Workouts);

    let walk = Rc::new(RefCell::new(Walk {
        size: 0,
        step: Step::Show,
        waited: 0,
        notes: Vec::new(),
        checked: 0,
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
                let workouts = w.global::<Workouts>();
                walk.waited += 1;
                match walk.step {
                    Step::Show => {
                        let (width, height) = SIZES[walk.size];
                        w.window().set_size(LogicalSize::new(width, height));
                        workouts.invoke_show_templates(true);
                        walk.step = Step::Shown;
                        walk.waited = 0;
                    }
                    Step::Shown => {
                        let listed = workouts.get_workouts().iter().filter(|x| x.builtin).count();
                        if walk.waited > 5 && workouts.get_templates_shown() && listed >= 18 {
                            let width = SIZES[walk.size].0;
                            let notes = check(&w, width);
                            walk.notes.extend(notes);
                            walk.checked += listed;
                            workouts.invoke_show_templates(false);
                            walk.step = Step::Hidden;
                            walk.waited = 0;
                        }
                    }
                    Step::Hidden => {
                        if walk.waited > 5 && !workouts.get_templates_shown() {
                            let width = SIZES[walk.size].0;
                            for group in GROUPS {
                                if !headings(&w, group).is_empty() {
                                    walk.notes
                                        .push(format!("{width}: {group:?} stays when hidden"));
                                }
                            }
                            walk.size += 1;
                            walk.step = if walk.size == SIZES.len() {
                                Step::Done
                            } else {
                                Step::Show
                            };
                        }
                    }
                    Step::Done => {}
                }
                if walk.step == Step::Done || started.elapsed() > LIMIT {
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
    assert_eq!(
        walk.step,
        Step::Done,
        "stuck at {:?}, size {}",
        walk.step,
        walk.size
    );
    assert_eq!(walk.checked, 22 * SIZES.len(), "templates checked");
    assert!(
        walk.notes.is_empty(),
        "{} problems, first:\n{}",
        walk.notes.len(),
        walk.notes
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
