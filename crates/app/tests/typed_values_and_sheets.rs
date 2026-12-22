//! Two promises of the sheets, on the window alone, without a model (what the page asks for is
//! recorded): a value still being typed goes along with the button that ends the sheet, and a
//! page left with a sheet open does not show it again on the return.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::rc::Rc;

use fennecpace::ui::{
    AppWindow, History, Nav, PaceZoneRow, Page, Run, RunMode, SafetyNotice, Settings, WorkoutShare,
    YourData,
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle as _, LogicalSize, ModelRc, VecModel};

/// The shown element with this role and label.
fn find(w: &AppWindow, role: AccessibleRole, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(w, label)
        .find(|e| e.accessible_role() == Some(role) && e.size().width > 0.0)
        .unwrap_or_else(|| unreachable!("no {role:?} \"{label}\""))
}

fn press(w: &AppWindow, label: &str) {
    find(w, AccessibleRole::Button, label).mock_single_click(PointerEventButton::Left);
}

/// Opens the stepper's field and types `text` over its value; the field stays open.
fn type_into(w: &AppWindow, label: &str, text: &str) {
    find(w, AccessibleRole::Spinbox, label).mock_single_click(PointerEventButton::Left);
    let backspace = char::from(Key::Backspace).to_string();
    for key in std::iter::once(backspace).chain(text.chars().map(String::from)) {
        w.window().dispatch_event(WindowEvent::KeyPressed {
            text: key.as_str().into(),
        });
        w.window().dispatch_event(WindowEvent::KeyReleased {
            text: key.as_str().into(),
        });
    }
}

#[test]
fn a_typed_value_goes_with_the_sheet_and_a_left_page_closes_its_sheets() {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.window().set_size(LogicalSize::new(1024.0, 2000.0));
    w.show().expect("shown");
    w.global::<Run>().set_mode(RunMode::None);
    let nav = w.global::<Nav>();
    let settings = w.global::<Settings>();
    let asked = Rc::new(RefCell::new(Vec::<String>::new()));
    let note = |what: &str| {
        let (asked, what) = (Rc::clone(&asked), what.to_owned());
        move |text: &str| asked.borrow_mut().push(format!("{what} {text}"))
    };

    // Export as .zwo: no pace stored yet, one typed, Export pressed.
    nav.set_page(Page::Workouts);
    let share = w.global::<WorkoutShare>();
    let typed = note("pace");
    share.on_type_zwift_pace(move |t| typed(&t));
    let sent = note("export");
    share.on_export_format(move || sent(""));
    share.set_format_can_zwo(true);
    share.set_format_zwo(true);
    share.set_format_can_export(false);
    share.set_format_open(true);
    // Another race chosen while a pace is typed: the pace belongs to the race before.
    let chosen = note("race");
    share.on_set_zwift_race(move |i| chosen(&i.to_string()));
    type_into(&w, "Zwift pace", "5:20");
    find(&w, AccessibleRole::RadioButton, "Half").mock_single_click(PointerEventButton::Left);
    assert_eq!(asked.take(), ["pace 5:20", "race 3"]);

    type_into(&w, "Zwift pace", "5:10");
    press(&w, "Export");
    share.set_format_open(false);
    assert_eq!(asked.take(), ["pace 5:10", "export "]);

    // A quick button's value, then Done.
    nav.set_page(Page::Settings);
    settings.set_page_tab(0);
    let typed = note("quick");
    settings.on_type_value(move |_, _, t| typed(&t));
    nav.set_quick_buttons(true);
    type_into(&w, "Selected speed", "7.3");
    press(&w, "Done");
    assert!(!nav.get_quick_buttons());
    assert_eq!(asked.take(), ["quick 7.3"]);

    // Every sheet that lives in the window only, then the page left.
    nav.set_quick_buttons(true);
    settings.set_pace_zones(ModelRc::new(VecModel::from(vec![PaceZoneRow::default()])));
    settings.set_pace_edit(0);
    settings.set_pace_suggest_open(true);
    settings.set_hr_suggest_open(true);
    settings.set_licences_open(true);
    settings.set_privacy_open(true);
    w.global::<YourData>().set_export_open(true);
    w.global::<SafetyNotice>().set_reading(true);
    slint::platform::update_timers_and_animations();
    nav.set_page(Page::History);
    slint::platform::update_timers_and_animations();
    assert!(!nav.get_quick_buttons());
    assert_eq!(settings.get_pace_edit(), -1);
    assert!(!settings.get_pace_suggest_open() && !settings.get_hr_suggest_open());
    assert!(!settings.get_licences_open() && !settings.get_privacy_open());
    assert!(!w.global::<YourData>().get_export_open());
    assert!(!w.global::<SafetyNotice>().get_reading());

    let history = w.global::<History>();
    history.set_confirm_all(true);
    history.set_export_open(true);
    slint::platform::update_timers_and_animations();
    nav.set_page(Page::Settings);
    slint::platform::update_timers_and_animations();
    assert!(!history.get_confirm_all() && !history.get_export_open());
}
