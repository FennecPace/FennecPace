//! The export sheet of a run keeps its place and size from the choice of a file to the result,
//! and the Zwift sheet that takes its place stands on the same axis with the same width. Only
//! one of the two is there at a time, and "Close" closes the one it stands in. The window
//! alone, without a model.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace::ui::{AppWindow, History, Nav, Page, RunSummary, WorkoutShare};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle as _, LogicalSize, ModelRc, VecModel};

/// A desktop and a phone.
const SIZES: [(f32, f32); 2] = [(1536.0, 864.0), (360.0, 800.0)];
const EXPORT: &str = "Export this run";
const ZWIFT: &str = "Export “Run” to Zwift";

/// Left, top, width and height of the sheet with this title, if it is there.
fn sheet(w: &AppWindow, title: &str) -> Option<[f32; 4]> {
    slint::platform::update_timers_and_animations();
    ElementHandle::find_by_accessible_label(w, title)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox))
        .map(|e| {
            let (at, size) = (e.absolute_position(), e.size());
            [at.x, at.y, size.width, size.height]
        })
}

fn press(w: &AppWindow, label: &str) {
    let mut buttons: Vec<_> = ElementHandle::find_by_accessible_label(w, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.size().width > 0.0)
        .collect();
    assert_eq!(buttons.len(), 1, "one {label:?} button");
    buttons.remove(0).invoke_accessible_default_action();
}

#[test]
fn an_export_moves_nothing_and_the_zwift_sheet_takes_the_same_place() {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.show().expect("shown");
    w.global::<Nav>().set_page(Page::History);
    let history = w.global::<History>();
    let share = w.global::<WorkoutShare>();
    history.set_runs(ModelRc::new(VecModel::from(vec![RunSummary::default()])));
    history.set_can_export_zwo(true);
    share.set_enabled(true);
    share.set_format_title("“Run” to Zwift".into());
    share.set_format_zwo(true);
    share.set_format_only_zwo(true);

    for (width, height) in SIZES {
        w.window().set_size(LogicalSize::new(width, height));
        history.set_export_message("".into());
        history.set_export_open(true);
        let before = sheet(&w, EXPORT).expect("the export sheet");

        history.set_export_busy(true);
        assert_eq!(sheet(&w, EXPORT), Some(before), "writing, {width}");
        history.set_export_busy(false);
        history.set_export_ok(true);
        history.set_export_message("Saved as /home/me/run.fit".into());
        assert_eq!(sheet(&w, EXPORT), Some(before), "written, {width}");

        share.set_format_open(true);
        let zwift = sheet(&w, ZWIFT).expect("the Zwift sheet");
        assert_eq!(sheet(&w, EXPORT), None, "one sheet at a time, {width}");
        assert_eq!(
            (zwift[0], zwift[2]),
            (before[0], before[2]),
            "left edge and width, {width}"
        );
        // Written while the sheet is open: it stays as it is.
        share.set_busy(true);
        assert_eq!(sheet(&w, ZWIFT), Some(zwift), "writing to Zwift, {width}");
        share.set_busy(false);
        share.set_format_open(false);
        assert_eq!(sheet(&w, ZWIFT), None);
        assert_eq!(sheet(&w, EXPORT), None, "not back again, {width}");

        history.set_export_open(true);
        assert!(sheet(&w, EXPORT).is_some());
        press(&w, "Close");
        assert_eq!(sheet(&w, EXPORT), None, "closed, {width}");
        assert!(!history.get_export_open());
    }
}
