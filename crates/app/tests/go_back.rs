//! The system's Back on the phone (`AppWindow.go-back`): one thing at a time, then the first
//! page, then out of the app. The window alone, without a model: what the model would do on a
//! callback is counted or done here.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::Cell;
use std::rc::Rc;

use fennecpace::ui::{
    AppWindow, History, InfoNote, Nav, Page, ReplayView, Run, RunMode, Settings, Theme, Workouts,
};
use slint::ComponentHandle as _;

#[test]
fn back_closes_one_thing_at_a_time_and_leaves_only_from_the_first_page() {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.global::<Theme>().set_compact(true);
    w.global::<Run>().set_mode(RunMode::None);
    let nav = w.global::<Nav>();

    nav.set_page(Page::Devices);
    assert!(!w.invoke_go_back(), "the first page: leave the app");

    // History: the export sheet, the replay, the run, the page.
    nav.set_page(Page::History);
    nav.set_history_detail(true);
    let history = w.global::<History>();
    history.set_export_open(true);
    history.set_replay(ReplayView {
        open: true,
        ..ReplayView::default()
    });
    let weak = w.as_weak();
    history.on_replay_close(move || {
        if let Some(w) = weak.upgrade() {
            w.global::<History>().set_replay(ReplayView::default());
        }
    });
    assert!(w.invoke_go_back());
    assert!(!history.get_export_open() && history.get_replay().open);
    nav.set_replay_speed(true);
    assert!(w.invoke_go_back());
    assert!(!nav.get_replay_speed() && history.get_replay().open);
    assert!(w.invoke_go_back());
    assert!(!history.get_replay().open && nav.get_history_detail());
    assert!(w.invoke_go_back());
    assert!(!nav.get_history_detail());
    assert_eq!(nav.get_page(), Page::History);
    assert!(w.invoke_go_back());
    assert_eq!(nav.get_page(), Page::Devices);

    // Workouts: the editor and the page go through the model, which asks about unsaved changes.
    nav.set_page(Page::Workouts);
    nav.set_workout_editor(true);
    let left = Rc::new(Cell::new((0, 0)));
    let workouts = w.global::<Workouts>();
    let count = Rc::clone(&left);
    workouts.on_leave_editor(move || count.set((count.get().0 + 1, count.get().1)));
    let count = Rc::clone(&left);
    workouts.on_leave_to_page(move |_| count.set((count.get().0, count.get().1 + 1)));
    assert!(w.invoke_go_back());
    assert_eq!(left.get(), (1, 0));
    nav.set_workout_editor(false);
    assert!(w.invoke_go_back());
    assert_eq!(left.get(), (1, 1));

    // Settings: a sheet, then the page.
    nav.set_page(Page::Settings);
    w.global::<Settings>().set_licences_open(true);
    assert!(w.invoke_go_back());
    assert!(!w.global::<Settings>().get_licences_open());
    // An explanation behind an "i" goes before the sheet or page under it.
    w.global::<Settings>().set_privacy_open(true);
    w.global::<InfoNote>()
        .invoke_show("Ramp rate".into(), "How fast".into());
    assert!(w.invoke_go_back());
    assert_eq!(w.global::<InfoNote>().get_title(), "");
    assert!(w.global::<Settings>().get_privacy_open());
    assert!(w.invoke_go_back());
    assert!(!w.global::<Settings>().get_privacy_open());
    assert!(w.invoke_go_back());
    assert_eq!(nav.get_page(), Page::Devices);

    // A run is never left or stopped by Back: it stays, in the small window.
    let stops = Rc::new(Cell::new(0));
    let count = Rc::clone(&stops);
    w.global::<Run>()
        .on_stop(move || count.set(count.get() + 1));
    w.global::<Run>().set_mode(RunMode::Free);
    assert!(!w.invoke_go_back());
    assert_eq!(stops.get(), 0);
}
