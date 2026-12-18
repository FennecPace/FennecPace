//! A drop-down that has the keyboard focus is set with the arrow keys: the real `AppWindow`,
//! binding and driver thread, headless, on the Target of a new workout's step in the editor.
//! Tab walks to it; Up and Down pick the option before and after the selected one, Home and
//! End the first and the last, and at either end the selection holds. The focus stays on the
//! drop-down while the model answers each change, so one key after the other works.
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

use fennecpace::ui::{AppWindow, Nav, Page, TargetMode, Workouts};
use fennecpace::{Options, attach};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model};

const LIMIT: Duration = Duration::from_secs(120);
/// Ticks between two keys, for focus and the model to settle.
const SETTLE: u32 = 8;
/// Keys (Tab and Up in turn) before giving up on reaching the Target drop-down.
const MAX_TABS: u32 = 240;

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-choice-keys-{}-{nanos}",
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

fn key(window: &AppWindow, key: Key) {
    let text: slint::SharedString = char::from(key).to_string().into();
    let w = window.window();
    w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.dispatch_event(WindowEvent::KeyReleased { text });
}

/// The target of the first step in the editor.
fn target(window: &AppWindow) -> Option<TargetMode> {
    window
        .global::<Workouts>()
        .get_editor_rows()
        .iter()
        .next()
        .map(|row| row.target)
}

/// What the test does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Open a new workout and wait for its step.
    Open,
    /// Tab, then Up: until the step's target changes, the focus is somewhere else. (A new
    /// step keeps the speed, the last option: Down would hold there.)
    Seek,
    /// The keys of `KEYS`, one by one.
    Keys(usize),
    Done,
}

/// After the Target drop-down took Up once: each key and whether the target then differs
/// from the one before the key.
const KEYS: [(Key, bool); 7] = [
    // Back to where it started: the focus is still on the drop-down.
    (Key::DownArrow, true),
    (Key::Home, true),
    // Held at the first option.
    (Key::UpArrow, false),
    (Key::Home, false),
    (Key::End, true),
    // Held at the last option.
    (Key::DownArrow, false),
    (Key::End, false),
];

struct Walk {
    phase: Phase,
    waited: u32,
    tabs: u32,
    /// The target the step started with, and the one before the key now waited for.
    first: Option<TargetMode>,
    before: Option<TargetMode>,
    /// The target after each key of `KEYS`.
    seen: Vec<Option<TargetMode>>,
    failures: Vec<String>,
}

impl Walk {
    fn tick(&mut self, w: &AppWindow) {
        self.waited += 1;
        if self.waited < SETTLE {
            return;
        }
        self.waited = 0;
        match self.phase {
            Phase::Open => {
                if target(w).is_some() {
                    self.first = target(w);
                    self.before = self.first;
                    self.phase = Phase::Seek;
                } else {
                    w.global::<Workouts>().invoke_new_workout();
                }
            }
            Phase::Seek => {
                if target(w) != self.first {
                    self.before = target(w);
                    key(w, KEYS[0].0);
                    self.phase = Phase::Keys(0);
                } else if self.tabs == MAX_TABS {
                    self.failures
                        .push("Tab never reached the Target drop-down".into());
                    self.phase = Phase::Done;
                } else if self.tabs.is_multiple_of(2) {
                    key(w, Key::Tab);
                    self.tabs += 1;
                } else {
                    key(w, Key::UpArrow);
                    self.tabs += 1;
                }
            }
            Phase::Keys(i) => {
                let now = target(w);
                let (pressed, changes) = KEYS[i];
                if (now != self.before) != changes {
                    self.failures.push(format!(
                        "key {i} ({:?}): {:?} then {now:?}, expected {}",
                        char::from(pressed),
                        self.before,
                        if changes { "a change" } else { "no change" }
                    ));
                }
                self.seen.push(now);
                self.before = now;
                match KEYS.get(i + 1) {
                    Some((next, _)) => {
                        key(w, *next);
                        self.phase = Phase::Keys(i + 1);
                    }
                    None => self.phase = Phase::Done,
                }
            }
            Phase::Done => {}
        }
    }
}

#[test]
fn arrow_keys_set_a_focused_drop_down() {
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
    window.window().set_size(LogicalSize::new(1536.0, 864.0));
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Workouts);

    let walk = Rc::new(RefCell::new(Walk {
        phase: Phase::Open,
        waited: 0,
        tabs: 0,
        first: None,
        before: None,
        seen: Vec::new(),
        failures: Vec::new(),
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
                walk.tick(&w);
                if walk.phase == Phase::Done || started.elapsed() > LIMIT {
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
    assert_eq!(walk.phase, Phase::Done, "stuck at {:?}", walk.phase);
    assert!(walk.failures.is_empty(), "{:#?}", walk.failures);
    // Down after the first Up is back at the start; Home is the first option, a pace.
    assert_eq!(walk.seen[0], walk.first);
    assert_eq!(walk.seen[1], Some(TargetMode::Pace));
    assert_ne!(
        walk.seen[4],
        Some(TargetMode::Pace),
        "End is another option"
    );
}
