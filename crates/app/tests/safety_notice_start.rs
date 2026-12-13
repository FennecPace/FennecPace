//! The safety notice at the first start, with the real `AppWindow`, binding and driver thread,
//! headless at 360x780: with no settings file it is on top from the first frame, its text is
//! not cut, a click on the page behind does nothing (the navigation stays, nothing connects),
//! and the agree button removes it and writes its version to the settings file. The sheet at
//! every size, the keyboard and the read-again sheet: `safety_notice_sheet.rs`.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::model::safety_notice;
use fennecpace::ui::{AppWindow, Connection, Nav, Page, SafetyNotice};
use fennecpace::{Options, attach, persist};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

const SIZE: (f32, f32) = (360.0, 780.0);
const LIMIT: Duration = Duration::from_secs(20);

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-safety-notice-{}-{nanos}",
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

fn all(window: &AppWindow, label: &str, role: AccessibleRole) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(window, label)
        .filter(|e| e.accessible_role() == Some(role))
        .filter(|e| e.size().width > 0.0 && e.size().height > 0.0)
        .collect()
}

/// Left, top, right, bottom.
fn rect(e: &ElementHandle) -> (f32, f32, f32, f32) {
    let (p, s) = (e.absolute_position(), e.size());
    (p.x, p.y, p.x + s.width, p.y + s.height)
}

fn click(window: &AppWindow, at: LogicalPosition) {
    let w = window.window();
    w.dispatch_event(WindowEvent::PointerMoved { position: at });
    w.dispatch_event(WindowEvent::PointerPressed {
        position: at,
        button: PointerEventButton::Left,
    });
    w.dispatch_event(WindowEvent::PointerReleased {
        position: at,
        button: PointerEventButton::Left,
    });
}

/// What is wrong with the notice on screen: it is missing, leaves the window, or a line of its
/// text is cut (not wholly above the agree button).
fn layout_problems(window: &AppWindow) -> Vec<String> {
    let mut problems = Vec::new();
    let frames = all(window, safety_notice::TITLE, AccessibleRole::Groupbox);
    let agree = all(window, safety_notice::AGREE, AccessibleRole::Button);
    let ([frame], [agree]) = (frames.as_slice(), agree.as_slice()) else {
        return vec![format!(
            "{} sheets and {} agree buttons",
            frames.len(),
            agree.len()
        )];
    };
    let frame = rect(frame);
    let agree = rect(agree);
    if frame.0 < 0.0 || frame.1 < 0.0 || frame.2 > SIZE.0 || frame.3 > SIZE.1 {
        problems.push(format!("the sheet is at {frame:?}"));
    }
    if agree.3 > frame.3 || agree.3 - agree.1 < 44.0 {
        problems.push(format!("the agree button is at {agree:?}"));
    }
    let mut lines = vec![safety_notice::LEAD];
    lines.extend(safety_notice::points(true));
    for line in lines {
        match all(window, line, AccessibleRole::Text).as_slice() {
            [text] => {
                let t = rect(text);
                if t.0 < frame.0 || t.2 > frame.2 || t.1 < frame.1 || t.3 > agree.1 {
                    problems.push(format!("{line:?} at {t:?} is cut"));
                }
            }
            other => problems.push(format!("{line:?} shown {} times", other.len())),
        }
    }
    problems
}

#[derive(Debug, Default)]
struct Walk {
    waited: u32,
    shown_at_start: bool,
    problems: Vec<String>,
    page_after_click: Option<Page>,
    connects: u32,
    clicks: u32,
    agreed: bool,
    gone: bool,
}

#[test]
fn the_first_start_waits_for_the_agreement_and_writes_it() {
    let dir = temp_dir();
    let path = dir.join("settings.json");
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = AppWindow::new().expect("window");
    window.window().set_size(LogicalSize::new(SIZE.0, SIZE.1));
    let controller = attach(
        &window,
        Options {
            settings_path: Some(path.clone()),
            features: Some("simulated-treadmill".to_owned()),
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
    let walk = Rc::new(RefCell::new(Walk {
        // Set by `attach` itself, before the driver's first view.
        shown_at_start: window.global::<SafetyNotice>().get_shown(),
        ..Walk::default()
    }));
    // A click that went through would show here first (the binding forwards it to the model,
    // which refuses a connect).
    {
        let connection = window.global::<Connection>();
        let reached = Rc::clone(&walk);
        connection.on_connect_simulator(move || reached.borrow_mut().connects += 1);
        let reached = Rc::clone(&walk);
        connection.on_start_scan(move || reached.borrow_mut().connects += 1);
    }
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Devices);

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
                walk.waited += 1;
                match walk.waited {
                    5 => walk.problems = layout_problems(&w),
                    6 => {
                        // The page behind: its navigation and its simulator card.
                        let frame = all(&w, safety_notice::TITLE, AccessibleRole::Groupbox)
                            .first()
                            .map(rect);
                        let mut targets = all(&w, "Workouts", AccessibleRole::Button);
                        targets.extend(all(&w, "Scan for devices", AccessibleRole::Button));
                        targets.extend(all(
                            &w,
                            "Connect Simulated treadmill",
                            AccessibleRole::Button,
                        ));
                        for e in &targets {
                            let (l, t, r, b) = rect(e);
                            let at = LogicalPosition::new(f32::midpoint(l, r), f32::midpoint(t, b));
                            let on_sheet = frame.is_some_and(|f| {
                                at.x >= f.0 && at.x <= f.2 && at.y >= f.1 && at.y <= f.3
                            });
                            if !on_sheet {
                                click(&w, at);
                                walk.clicks += 1;
                            }
                        }
                    }
                    10 => walk.page_after_click = Some(w.global::<Nav>().get_page()),
                    11 => {
                        if let Some(agree) =
                            all(&w, safety_notice::AGREE, AccessibleRole::Button).first()
                        {
                            agree.invoke_accessible_default_action();
                            walk.agreed = true;
                        }
                    }
                    n if n > 11 && !w.global::<SafetyNotice>().get_shown() => {
                        walk.gone =
                            all(&w, safety_notice::AGREE, AccessibleRole::Button).is_empty();
                        let _ = slint::quit_event_loop();
                    }
                    _ => {}
                }
                if started.elapsed() > LIMIT {
                    let _ = slint::quit_event_loop();
                }
            },
        );
    }
    slint::run_event_loop_until_quit().expect("event loop");
    drop(timer);
    controller.shut_down();
    let stored = persist::load(&path);
    let _ = std::fs::remove_dir_all(&dir);

    let walk = walk.borrow();
    assert!(walk.shown_at_start, "the notice is up from the first frame");
    assert!(walk.problems.is_empty(), "{:#?}", walk.problems);
    assert_eq!(
        walk.page_after_click,
        Some(Page::Devices),
        "a click went through"
    );
    assert!(walk.clicks > 0, "nothing of the page behind to click");
    assert_eq!(walk.connects, 0, "a click reached the page");
    assert!(walk.agreed, "the agree button was there");
    assert!(walk.gone, "agreeing removes the notice");
    let persist::Loaded::Read(settings) = stored else {
        panic!("the settings file was written: {stored:?}");
    };
    assert_eq!(settings.safety_notice, safety_notice::VERSION);
}
