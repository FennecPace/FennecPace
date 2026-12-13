//! A stepper's value can be clicked and typed: the real `AppWindow`, binding and driver
//! thread, headless, on the maximum heart rate in Settings. A click opens the field in the
//! value's slot (nothing moves), Enter hands the text to the model, which applies it as the
//! buttons would, and so does leaving the field; Escape drops it, text without a number changes nothing, a value past the
//! limit holds at it.
//!
//! Then, on the Treadmill tab, sequences across the two cap steppers (max speed, max
//! incline): the pointer over a value, a click on the other value while one is open, + / −
//! while open (the typed text is dropped, then one step), a click elsewhere, Tab, Enter,
//! Escape. After each step at most one
//! stepper is open and every closed one shows its value with its unit. The value is drawn
//! inside the slot that carries the hover outline, so nothing is ever painted over it.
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

use fennecpace::ui::{AppWindow, Nav, Page, SettingOption, Settings};
use fennecpace::{Options, attach};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

const LIMIT: Duration = Duration::from_secs(60);
/// Ticks to wait before deciding that nothing changed.
const QUIET: u32 = 10;

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-stepper-typing-{}-{nanos}",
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

/// The value of the maximum heart rate stepper.
fn spinbox(window: &AppWindow) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(window, "Max heart rate")
        .find(|e| e.accessible_role() == Some(AccessibleRole::Spinbox))
}

/// A spin box on Settings by its label.
fn stepper(window: &AppWindow, label: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(window, label)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Spinbox) && e.size().width > 0.0)
}

fn button(window: &AppWindow, label: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(window, label)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.size().width > 0.0)
}

fn centre(e: &ElementHandle) -> LogicalPosition {
    let (x, y, w, h) = place(e);
    LogicalPosition::new(x + w / 2.0, y + h / 2.0)
}

/// The two steppers of the sequences, with the unit their value ends in.
const SPEED: (&str, &str) = ("Max speed", " km/h");
const INCLINE: (&str, &str) = ("Max incline", " %");

/// One step of a sequence.
#[derive(Clone, Copy, Debug)]
enum Act {
    /// Click the value.
    Open((&'static str, &'static str)),
    /// Pointer over the value, no click.
    Hover((&'static str, &'static str)),
    /// Click the button with this label.
    Press(&'static str),
    /// Click the empty row area left of the value.
    ClickAway((&'static str, &'static str)),
    Key(Key),
    Type(&'static str),
    /// Which stepper is open, if any.
    Editing(Option<(&'static str, &'static str)>),
    /// The maximum speed in the model (hundredths of km/h).
    CapSpeed(i32),
}

const SEQUENCE: &[Act] = &[
    // The pointer over a closed value: it stays shown.
    Act::Hover(SPEED),
    Act::Editing(None),
    // Open one, pointer over the other.
    Act::Open(SPEED),
    Act::Editing(Some(SPEED)),
    Act::Hover(INCLINE),
    Act::Editing(Some(SPEED)),
    Act::Hover(SPEED),
    Act::Editing(Some(SPEED)),
    Act::Key(Key::Escape),
    Act::Editing(None),
    // Open one, click the other: the first closes, the second opens.
    Act::Open(SPEED),
    Act::Open(INCLINE),
    Act::Editing(Some(INCLINE)),
    Act::Key(Key::Escape),
    Act::Editing(None),
    Act::CapSpeed(1200),
    // − and + while open: the typed text is dropped, then one step.
    Act::Open(SPEED),
    Act::Type("9"),
    Act::Press("Decrease Max speed"),
    Act::Editing(None),
    Act::CapSpeed(1150),
    Act::Open(SPEED),
    Act::Type("7"),
    Act::Press("Increase Max speed"),
    Act::Editing(None),
    Act::CapSpeed(1200),
    // A click elsewhere, then Tab: closed in the end.
    Act::Open(SPEED),
    Act::ClickAway(SPEED),
    Act::Key(Key::Tab),
    Act::Editing(None),
    // Tab and Enter close it; the unchanged text changes nothing.
    Act::Open(SPEED),
    Act::Key(Key::Tab),
    Act::Editing(None),
    Act::Open(INCLINE),
    Act::Key(Key::Return),
    Act::Editing(None),
    Act::CapSpeed(1200),
];

/// Whether a stepper is open: closed, it shows the value with its unit.
fn open(window: &AppWindow, which: (&str, &str)) -> Option<bool> {
    let value = stepper(window, which.0)?.accessible_value()?;
    Some(!value.ends_with(which.1))
}

/// After every step: at most one open, every closed one shows a number and its unit.
fn check_steppers(window: &AppWindow, after: usize, failures: &mut Vec<String>) {
    let mut opened = 0;
    for which in [SPEED, INCLINE] {
        let Some(e) = stepper(window, which.0) else {
            failures.push(format!("step {after}: {} not found", which.0));
            continue;
        };
        let value = e.accessible_value().unwrap_or_default();
        if open(window, which) == Some(true) {
            opened += 1;
        } else if value
            .strip_suffix(which.1)
            .is_none_or(|n| n.trim().parse::<f32>().is_err())
        {
            failures.push(format!("step {after}: {} shows {value:?}", which.0));
        }
    }
    if opened > 1 {
        failures.push(format!("step {after}: {opened} steppers open"));
    }
}

/// Every stepper draws its value inside the slot that carries the hover outline and press
/// tint, so no hover state is painted over the number.
fn check_value_inside_slot(window: &AppWindow, failures: &mut Vec<String>) {
    let slots: Vec<_> = ElementHandle::find_by_element_id(window, "Stepper::num").collect();
    if slots.is_empty() {
        failures.push("no stepper slot found".into());
    }
    for slot in slots {
        if slot
            .query_descendants()
            .match_id("Stepper::shown")
            .find_first()
            .is_none()
        {
            failures.push("a stepper's value is not inside its slot".into());
        }
    }
}

#[derive(Default)]
struct Sequence {
    step: usize,
    waited: u32,
}

/// Ticks between steps, for focus and the model to settle.
const SETTLE: u32 = 8;

/// One tick of the sequences; true when finished.
fn sequence_tick(w: &AppWindow, seq: &mut Sequence, failures: &mut Vec<String>) -> bool {
    let Some(&act) = SEQUENCE.get(seq.step) else {
        return true;
    };
    seq.waited += 1;
    if seq.waited < SETTLE {
        return false;
    }
    let window = w.window();
    let mut next = true;
    match act {
        Act::Open(which) | Act::Hover(which) | Act::ClickAway(which) => {
            if let Some(e) = stepper(w, which.0) {
                let mut at = centre(&e);
                if matches!(act, Act::ClickAway(_)) {
                    at.x -= 250.0;
                }
                window.dispatch_event(WindowEvent::PointerMoved { position: at });
                if !matches!(act, Act::Hover(_)) {
                    let button = PointerEventButton::Left;
                    window.dispatch_event(WindowEvent::PointerPressed {
                        position: at,
                        button,
                    });
                    window.dispatch_event(WindowEvent::PointerReleased {
                        position: at,
                        button,
                    });
                }
            } else {
                failures.push(format!("step {}: {} not found", seq.step, which.0));
            }
        }
        Act::Press(label) => match button(w, label) {
            Some(b) => b.mock_single_click(PointerEventButton::Left),
            None => failures.push(format!("step {}: no button {label}", seq.step)),
        },
        Act::Key(k) => key(w, &char::from(k).to_string()),
        Act::Type(text) => type_text(w, text),
        Act::Editing(expected) => {
            let actual = [SPEED, INCLINE]
                .into_iter()
                .find(|&which| open(w, which) == Some(true));
            if actual != expected {
                failures.push(format!(
                    "step {}: open {actual:?}, expected {expected:?}",
                    seq.step
                ));
            }
        }
        Act::CapSpeed(expected) => {
            let actual = w.global::<Settings>().get_cap_speed();
            next = actual == expected || seq.waited > 200;
            if next && actual != expected {
                failures.push(format!(
                    "step {}: maximum speed {actual}, expected {expected}",
                    seq.step
                ));
            }
        }
    }
    if next {
        check_steppers(w, seq.step, failures);
        seq.step += 1;
        seq.waited = 0;
    }
    false
}

/// Top-left corner and size of an element.
fn place(e: &ElementHandle) -> (f32, f32, f32, f32) {
    let at = e.absolute_position();
    let size = e.size();
    (at.x, at.y, size.width, size.height)
}

fn key(window: &AppWindow, text: &str) {
    let w = window.window();
    w.dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    w.dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}

fn type_text(window: &AppWindow, text: &str) {
    for c in text.chars() {
        key(window, &c.to_string());
    }
}

/// One case: what is typed, the key that ends it, and the maximum heart rate expected after.
struct Case {
    text: &'static str,
    end: Key,
    expect: i32,
    /// The model answers with a new value (else: wait `QUIET` ticks and see nothing changed).
    changes: bool,
}

const CASES: [Case; 6] = [
    Case {
        text: "185",
        end: Key::Return,
        expect: 185,
        changes: true,
    },
    Case {
        text: "150",
        end: Key::Escape,
        expect: 185,
        changes: false,
    },
    Case {
        text: "abc",
        end: Key::Return,
        expect: 185,
        changes: false,
    },
    Case {
        text: "",
        end: Key::Return,
        expect: 185,
        changes: false,
    },
    Case {
        text: "231",
        end: Key::Return,
        expect: 230,
        changes: true,
    },
    // Leaving the field (Tab to the next control) hands the text over too.
    Case {
        text: "170,4",
        end: Key::Tab,
        expect: 170,
        changes: true,
    },
];

#[derive(Default)]
struct Walk {
    case: usize,
    /// 0: not opened yet; 1: opened and typed, waiting for the field; 2: ended, waiting for
    /// the model.
    phase: u8,
    waited: u32,
    done: bool,
    sequence: Sequence,
    sequences_done: bool,
    /// Ticks since the Treadmill tab (the caps) was opened for the sequences.
    on_caps: u32,
    home: Option<(f32, f32, f32, f32)>,
    failures: Vec<String>,
}

#[test]
fn a_stepper_value_is_typed_with_the_keyboard() {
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
    window.window().set_size(LogicalSize::new(1024.0, 9000.0));
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Settings);
    // The maximum heart rate is on the Heart rate tab; the caps on Treadmill (see below).
    window.global::<Settings>().set_page_tab(2);
    window
        .global::<Settings>()
        .invoke_set_option(SettingOption::HeartRateZones, true);

    let walk = Rc::new(RefCell::new(Walk::default()));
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
                let hr_max = w.global::<Settings>().get_hr_max();
                if !walk.done
                    && let Some(field) = spinbox(&w).filter(|e| e.size().width > 0.0)
                {
                    let case = &CASES[walk.case];
                    walk.waited += 1;
                    match walk.phase {
                        0 if walk.waited > 5 => {
                            let home = *walk.home.get_or_insert(place(&field));
                            if place(&field) != home {
                                walk.failures
                                    .push(format!("value moved before {}", case.text));
                            }
                            field.mock_single_click(PointerEventButton::Left);
                            // The field opens with the value selected: Backspace empties it.
                            key(&w, &char::from(Key::Backspace).to_string());
                            type_text(&w, case.text);
                            walk.phase = 1;
                            walk.waited = 0;
                        }
                        1 => {
                            // The field shows what was typed, in the value's slot.
                            if field.accessible_value().as_deref() == Some(case.text) {
                                if Some(place(&field)) != walk.home {
                                    walk.failures.push(format!("field moved for {}", case.text));
                                }
                                key(&w, &char::from(case.end).to_string());
                                walk.phase = 2;
                                walk.waited = 0;
                            } else if walk.waited > 50 {
                                walk.failures.push(format!(
                                    "field never showed {:?}: {:?}",
                                    case.text,
                                    field.accessible_value()
                                ));
                                walk.done = true;
                            }
                        }
                        2 => {
                            let settled = if case.changes {
                                hr_max == case.expect
                            } else {
                                walk.waited > QUIET
                            };
                            if settled || walk.waited > 200 {
                                let shown = field.accessible_value().unwrap_or_default();
                                if hr_max != case.expect || shown != format!("{} bpm", case.expect)
                                {
                                    walk.failures.push(format!(
                                        "{:?}: maximum {hr_max}, shown {shown:?}, expected {}",
                                        case.text, case.expect
                                    ));
                                }
                                walk.case += 1;
                                walk.phase = 0;
                                walk.waited = 0;
                                walk.done = walk.case == CASES.len();
                            }
                        }
                        _ => {}
                    }
                }
                if walk.done && !walk.sequences_done && walk.on_caps < 5 {
                    // The caps are on the Treadmill tab: open it, let it lay out.
                    w.global::<Settings>().set_page_tab(3);
                    walk.on_caps += 1;
                } else if walk.done && !walk.sequences_done {
                    let walk = &mut *walk;
                    walk.sequences_done = sequence_tick(&w, &mut walk.sequence, &mut walk.failures);
                    if walk.sequences_done {
                        check_value_inside_slot(&w, &mut walk.failures);
                    }
                }
                if walk.sequences_done || started.elapsed() > LIMIT {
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
        "stuck at case {} phase {}",
        walk.case, walk.phase
    );
    assert!(
        walk.sequences_done,
        "sequences stuck at step {}: {:?}",
        walk.sequence.step,
        SEQUENCE.get(walk.sequence.step)
    );
    assert!(walk.failures.is_empty(), "{:#?}", walk.failures);
}
