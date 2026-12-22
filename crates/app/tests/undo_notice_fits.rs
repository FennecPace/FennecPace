//! The notice after a delete holds the name the user gave: however long it is, or one long word,
//! all of its lines and both buttons stay inside the notice, the buttons at its middle where they
//! stand beside the name. It is as wide as the list it lies over. The window alone, without a model.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use fennecpace::ui::{AppWindow, History, LeavePrompt, Nav, Page, Workouts};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle as _, LogicalSize};
use support::SLACK;

/// Wide, medium and phone.
const SIZES: [(f32, f32); 3] = [(1440.0, 900.0), (1100.0, 700.0), (360.0, 720.0)];
const TITLES: [&str; 4] = [
    "Deleted “Run”",
    "Deleted “Anaerobic Interval”",
    "Deleted “New workoutcsdasdasdasd”",
    "Deleted “Averyveryveryverylongwordthatneverends and some more words”",
];
/// Left, top, right and bottom edge.
type Edges = (f32, f32, f32, f32);

fn shown(w: &AppWindow, label: &str) -> Vec<Edges> {
    ElementHandle::find_by_accessible_label(w, label)
        .filter(|e| e.size().width > 0.0)
        .map(|e| {
            let (at, size) = (e.absolute_position(), e.size());
            (at.x, at.y, at.x + size.width, at.y + size.height)
        })
        .collect()
}

fn inside(inner: Edges, outer: Edges) -> bool {
    inner.0 >= outer.0 - SLACK
        && inner.1 >= outer.1 - SLACK
        && inner.2 <= outer.2 + SLACK
        && inner.3 <= outer.3 + SLACK
}

#[test]
fn a_long_name_stays_inside_the_notice_with_its_buttons() {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.show().expect("shown");
    let mut wrong = Vec::new();
    for (width, height) in SIZES {
        w.window().set_size(LogicalSize::new(width, height));
        for page in [Page::Workouts, Page::History] {
            w.global::<Nav>().set_page(page);
            let mut undo_width = None;
            for title in TITLES {
                w.global::<Workouts>().set_undo_text(title.into());
                w.global::<History>().set_undo_text(title.into());
                slint::platform::update_timers_and_animations();
                let case = format!("{page:?} at {width}, {title}");

                // The notice carries its title as its name, and so does the text in it.
                let named = shown(&w, title);
                let notice = named
                    .iter()
                    .copied()
                    .max_by(|a, b| (a.2 - a.0).total_cmp(&(b.2 - b.0)))
                    .unwrap_or_else(|| unreachable!("{case}: no notice"));
                assert!(named.len() > 1, "{case}: the text is found too");
                let undo = shown(&w, "Undo");
                let dismiss = shown(&w, "Dismiss");
                assert!(!undo.is_empty() && !dismiss.is_empty(), "{case}: buttons");
                for part in named.iter().chain(&undo).chain(&dismiss) {
                    if !inside(*part, notice) {
                        wrong.push(format!("{case}: {part:?} outside {notice:?}"));
                    }
                }
                let new = shown(&w, "New workout");
                if let (Page::Workouts, Some(list)) = (page, new.first())
                    && (notice.0 > list.0 + SLACK || notice.2 < list.2 - SLACK)
                {
                    wrong.push(format!("{case}: {notice:?} narrower than {list:?}"));
                }
                let middle = |e: Edges| f32::midpoint(e.1, e.3);
                if width > 700.0 {
                    if (notice.2 - notice.0 - if width >= 1500.0 { 400.0 } else { 300.0 }).abs()
                        > SLACK
                    {
                        wrong.push(format!("{case}: {notice:?} is not as wide as the list"));
                    }
                    for button in [undo[0], dismiss[0]] {
                        if (middle(button) - middle(notice)).abs() > SLACK {
                            wrong.push(format!(
                                "{case}: {button:?} not at the middle of {notice:?}"
                            ));
                        }
                    }
                }
                // Not squeezed either: as wide as beside the shortest name.
                let now = undo[0].2 - undo[0].0;
                if (now - *undo_width.get_or_insert(now)).abs() > SLACK {
                    wrong.push(format!("{case}: Undo is {now} wide"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    // Not beside a question that waits for an answer.
    let noticed = |w: &AppWindow| {
        slint::platform::update_timers_and_animations();
        !shown(w, "Undo").is_empty()
    };
    w.global::<Nav>().set_page(Page::Workouts);
    assert!(noticed(&w));
    w.global::<Workouts>().set_leave_prompt(LeavePrompt::Leave);
    assert!(!noticed(&w), "unsaved changes");
    w.global::<Workouts>().set_leave_prompt(LeavePrompt::None);
    w.global::<Nav>().set_page(Page::History);
    assert!(noticed(&w));
    w.global::<History>().set_confirm_all(true);
    assert!(!noticed(&w), "delete all");
}
