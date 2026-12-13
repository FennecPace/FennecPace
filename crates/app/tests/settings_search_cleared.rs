//! The search of the Settings page does not outlive the page: text typed into the field is gone
//! when Settings is left and opened again, and the page shows its tab bar with the tab that was
//! open. Leaving for another page and for a run (the run screen stands in for every page) both
//! count. The real `AppWindow`, headless, without the host.
//!
//! The Slint testing platform allows one platform per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace::ui::{AppWindow, Nav, Page, Run, RunMode, Settings};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalSize};

const FIELD: &str = "Search settings";
/// The tab open before the search: Treadmill.
const TAB: i32 = 3;

fn settle() {
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
    }
}

fn field(window: &AppWindow) -> ElementHandle {
    ElementHandle::find_by_accessible_label(window, FIELD)
        .find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::TextInput))
        .expect("the search field of Settings")
}

/// The tab bar exists only while there is no search (`if !root.searching`).
fn tab_bar_shown(window: &AppWindow) -> bool {
    ElementHandle::find_by_element_id(window, "SettingsPage::tabs")
        .next()
        .is_some()
}

/// Opens Settings, types `query` into its field, then leaves with `leave` and comes back.
fn type_leave_and_return(window: &AppWindow, query: &str, leave: impl Fn(), back: impl Fn()) {
    let settings = window.global::<Settings>();
    window.global::<Nav>().set_page(Page::Settings);
    settle();
    field(window).set_accessible_value(query);
    settle();
    assert_eq!(
        settings.get_search(),
        query,
        "typed text reaches the search"
    );
    assert!(
        !tab_bar_shown(window),
        "the results replace the tab bar while searching"
    );

    leave();
    settle();
    assert_eq!(
        settings.get_search(),
        "",
        "leaving Settings empties its search"
    );

    back();
    settle();
    let value = field(window).accessible_value().unwrap_or_default();
    assert_eq!(value, "", "Settings opened again: the field is empty");
    assert!(
        tab_bar_shown(window),
        "Settings opened again: the tab bar shows"
    );
    assert_eq!(settings.get_page_tab(), TAB, "the open tab is kept");
}

#[test]
fn the_search_is_empty_when_settings_is_opened_again() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().expect("window");
    window.window().set_size(LogicalSize::new(1536.0, 864.0));
    window.show().expect("shown");
    window.global::<Settings>().set_page_tab(TAB);

    // Another page, then back.
    type_leave_and_return(
        &window,
        "lap",
        || window.global::<Nav>().set_page(Page::Devices),
        || window.global::<Nav>().set_page(Page::Settings),
    );

    // A run covers every page; Settings is still the page underneath when it ends.
    type_leave_and_return(
        &window,
        "speed",
        || window.global::<Run>().set_mode(RunMode::Free),
        || window.global::<Run>().set_mode(RunMode::None),
    );

    // Staying on the page keeps the search.
    field(&window).set_accessible_value("ramp");
    settle();
    window.global::<Settings>().set_page_tab(TAB);
    settle();
    assert_eq!(window.global::<Settings>().get_search(), "ramp");
}
