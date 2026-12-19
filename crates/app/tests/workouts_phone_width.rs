//! Every phone page of Workouts is exactly as wide as the window, whatever the workout: the real
//! `AppWindow`, binding and driver thread, headless. At 360 and 412 px wide (phone layout) each
//! template is opened from the list (a tap on its card), the editor is measured, Back is tapped
//! and the list is measured again. Nothing of the page may reach past the right edge of the
//! window: long text wraps or elides inside it.
//!
//! The templates have long shorthands (wider than a phone): a hidden helper of the page that
//! holds the shorthand for "Copy shorthand" once gave the page its text width as a minimum, and
//! the editor and then the list were laid out twice as wide as the screen.
//!
//! Elements are found by their names and labels, which debug builds carry (see `build.rs`).
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::RefCell;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace::ui::{AppWindow, Nav, Page, Workouts};
use fennecpace::{Options, attach};
use i_slint_backend_testing::{ElementHandle, ElementRoot};
use slint::{ComponentHandle, LogicalSize, Model};

const LIMIT: Duration = Duration::from_secs(180);
/// Phone widths (logical px): a small phone and a common one.
const WIDTHS: [f32; 2] = [360.0, 412.0];
/// Tall enough to hold the whole template list unscrolled: only cards inside the window are
/// found.
const HEIGHT: f32 = 5000.0;
/// Rounding of the layout.
const SLACK: f32 = 0.5;
/// Label of the editor's name field: present only while the editor page is open.
const NAME_FIELD: &str = "Workout name";
const BACK: &str = "Back to the workouts";

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-workouts-width-{}-{nanos}",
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

fn find(window: &AppWindow, label: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(window, label).next()
}

/// What of the window's visible tree reaches past its right edge, and the page's own width.
fn overflow(window: &AppWindow, width: f32) -> (Option<f32>, Vec<String>) {
    let mut page = None;
    let mut out = Vec::new();
    window.root_element().visit_descendants(|e| {
        let name = e.type_name().unwrap_or_default();
        if name == "WorkoutsPage" {
            page = Some(e.size().width);
        }
        let right = e.absolute_position().x + e.size().width;
        if right > width + SLACK {
            out.push(format!(
                "{name} {:?} right edge {right}",
                e.accessible_label().unwrap_or_default()
            ));
        }
        ControlFlow::<()>::Continue(())
    });
    (page, out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Resize to the width, show the templates.
    Begin,
    /// Wait for the list, then tap the template's card.
    Open,
    /// Wait for the editor of that template.
    Opening,
    /// Measure the editor, tap Back.
    Editor,
    /// Wait for the list, measure it.
    Closing,
    Done,
}

struct Walk {
    step: Step,
    width: usize,
    template: usize,
    /// Template names, in list order.
    names: Vec<String>,
    /// "<width> <page> <template>: <finding>" for every overflow, and the pages measured.
    findings: Vec<String>,
    measured: u32,
    /// Characters of the longest shorthand seen.
    longest: usize,
}

impl Walk {
    fn measure(&mut self, window: &AppWindow, page: &str) {
        let width = WIDTHS[self.width];
        let (page_width, out) = overflow(window, width);
        let at = format!("{width} {page} {}", self.names[self.template]);
        match page_width {
            Some(w) if (w - width).abs() <= SLACK => {}
            other => self.findings.push(format!("{at}: page width {other:?}")),
        }
        self.findings
            .extend(out.into_iter().map(|o| format!("{at}: {o}")));
        self.measured += 1;
    }

    fn tick(&mut self, window: &AppWindow) {
        let workouts = window.global::<Workouts>();
        match self.step {
            Step::Begin => {
                let size = LogicalSize::new(WIDTHS[self.width], HEIGHT);
                window.window().set_size(size);
                workouts.invoke_show_templates(true);
                self.step = Step::Open;
            }
            Step::Open => {
                if self.names.is_empty() {
                    self.names = workouts
                        .get_workouts()
                        .iter()
                        .filter(|w| w.builtin)
                        .map(|w| w.name.to_string())
                        .collect();
                }
                let Some(name) = self.names.get(self.template) else {
                    return;
                };
                if let Some(card) = find(window, name) {
                    card.invoke_accessible_default_action();
                    self.step = Step::Opening;
                }
            }
            Step::Opening => {
                if workouts.get_selected_name().as_str() == self.names[self.template]
                    && workouts.get_editor_rows().row_count() > 0
                    && find(window, NAME_FIELD).is_some()
                {
                    self.step = Step::Editor;
                }
            }
            Step::Editor => {
                self.longest = self.longest.max(workouts.get_shorthand().chars().count());
                self.measure(window, "editor");
                find(window, BACK)
                    .expect("Back")
                    .invoke_accessible_default_action();
                self.step = Step::Closing;
            }
            Step::Closing => {
                if find(window, NAME_FIELD).is_none() {
                    self.measure(window, "list");
                    self.template += 1;
                    self.step = Step::Open;
                    if self.template == self.names.len() {
                        self.template = 0;
                        self.width += 1;
                        self.step = if self.width == WIDTHS.len() {
                            Step::Done
                        } else {
                            Step::Begin
                        };
                    }
                }
            }
            Step::Done => {}
        }
    }
}

#[test]
fn every_template_fits_the_phone_editor_and_the_list_after_it() {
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
        .set_size(LogicalSize::new(WIDTHS[0], HEIGHT));
    window.show().expect("shown");
    window.global::<Nav>().set_page(Page::Workouts);

    let walk = Rc::new(RefCell::new(Walk {
        step: Step::Begin,
        width: 0,
        template: 0,
        names: Vec::new(),
        findings: Vec::new(),
        measured: 0,
        longest: 0,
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
        "stuck at {:?}, width {}, template {}",
        walk.step,
        walk.width,
        walk.template
    );
    assert!(walk.names.len() >= 5, "templates: {:?}", walk.names);
    // Long workouts among them: a shorthand of 60 characters is wider than a phone.
    assert!(walk.longest >= 60, "longest shorthand {}", walk.longest);
    // Editor and list, per template and width.
    assert_eq!(walk.measured as usize, 2 * walk.names.len() * WIDTHS.len());
    assert!(
        walk.findings.is_empty(),
        "{} overflows, first:\n{}",
        walk.findings.len(),
        walk.findings
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
