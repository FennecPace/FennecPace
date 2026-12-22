//! The choice of what "Send to another device" sends: "Everything" or "Workouts only" with a
//! list of the saved workouts. The choice, Close and "Show codes" stand where they stand in
//! every state (everything, one workout, many workouts that scroll, none chosen), "Show
//! codes" stays inside the window and is off exactly when the model says nothing can be
//! sent; the ticks, "All", "None" and "Show codes" reach the model's callbacks. The workout
//! library's "Send to another device" reaches its callback. Headless with the software
//! renderer, on a phone and on a desktop.
//!
//! One test: one platform per process.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use fennecpace::ui::{AppWindow, Nav, Page, PhoneTransfer, Theme, TransferSend};
use i_slint_backend_testing::AccessibleRole;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, LogicalSize, ModelRc, SharedString, VecModel};
use support::render::{Headless, settle};
use support::{all, at, one};

/// A small phone, a phone held upright and a desktop window.
const SIZES: [(u32, u32, bool); 3] = [(360, 640, true), (360, 900, true), (1545, 1100, false)];

/// One state of the choice: what the model would set.
struct State {
    name: &'static str,
    workouts_only: bool,
    workouts: usize,
    picked: bool,
    can_make: bool,
}

const STATES: [State; 6] = [
    State {
        name: "everything, no workouts",
        workouts_only: false,
        workouts: 0,
        picked: false,
        can_make: true,
    },
    State {
        name: "no workouts",
        workouts_only: true,
        workouts: 0,
        picked: false,
        can_make: false,
    },
    State {
        name: "everything",
        workouts_only: false,
        workouts: 40,
        picked: true,
        can_make: true,
    },
    State {
        name: "one workout",
        workouts_only: true,
        workouts: 1,
        picked: true,
        can_make: true,
    },
    State {
        name: "many workouts",
        workouts_only: true,
        workouts: 40,
        picked: true,
        can_make: true,
    },
    State {
        name: "none chosen",
        workouts_only: true,
        workouts: 40,
        picked: false,
        can_make: false,
    },
];

fn names(n: usize) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        (1..=n)
            .map(|i| SharedString::from(format!("Workout {i}")))
            .collect::<Vec<_>>(),
    ))
}

#[test]
fn the_choice_keeps_its_controls_in_place_and_reaches_the_model() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    app.global::<Nav>().set_page(Page::Settings);
    let transfer = app.global::<PhoneTransfer>();
    transfer.set_send_offered(true);
    transfer.set_receive_offered(true);
    transfer.set_send_everything(
        "Your settings with the pace and heart-rate zones, and your 40 workouts.".into(),
    );
    let asked = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&asked);
    transfer.on_send_pick(move |i, on| log.borrow_mut().push(format!("pick {i} {on}")));
    let log = Rc::clone(&asked);
    transfer.on_send_pick_all(move |all| log.borrow_mut().push(format!("all {all}")));
    let log = Rc::clone(&asked);
    transfer.on_make_codes(move || log.borrow_mut().push("make".to_owned()));
    let log = Rc::clone(&asked);
    transfer.on_send_workouts(move || log.borrow_mut().push("library".to_owned()));

    for (width, height, phone) in SIZES {
        app.global::<Theme>().set_compact(phone);
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));

        // The sheet is as high as its list needs: one place for each number of workouts.
        let mut places = std::collections::HashMap::new();
        for state in &STATES {
            transfer.set_send(TransferSend::Choose);
            transfer.set_send_workouts_only(state.workouts_only);
            transfer.set_send_names(names(state.workouts));
            transfer.set_send_picked(ModelRc::new(VecModel::from(vec![
                state.picked;
                state.workouts
            ])));
            transfer.set_send_summary(if state.can_make {
                "1 of 40 chosen: 1 code.".into()
            } else {
                "No workout chosen: tick at least one to send.".into()
            });
            transfer.set_send_summary_warning(!state.can_make);
            transfer.set_send_can_make(state.can_make);
            settle();
            let here = format!("{width}x{height}, {}", state.name);

            let choice = one(&app, "What to send", AccessibleRole::RadioGroup);
            let close = one(&app, "Close", AccessibleRole::Button);
            let make = one(&app, "Show codes", AccessibleRole::Button);
            let now = (at(&choice), at(&close), at(&make));
            assert_eq!(*places.entry(state.workouts).or_insert(now), now, "{here}");
            assert_eq!(make.accessible_enabled(), Some(state.can_make), "{here}");
            let (pos, size) = at(&make);
            assert!(
                pos.y + size.height <= height as f32 && pos.y >= 0.0,
                "{here}: Show codes in the window at {pos:?}"
            );
            let ticks = all(&app, "Send Workout 1", AccessibleRole::Checkbox);
            if state.workouts_only {
                assert_eq!(ticks.len(), state.workouts.min(1), "{here}");
            }
            if state.workouts_only && state.workouts > 0 {
                assert_eq!(ticks[0].accessible_checked(), Some(state.picked), "{here}");
            } else {
                assert!(ticks.is_empty(), "{here}: no list");
                assert!(
                    all(&app, "None", AccessibleRole::Button).is_empty(),
                    "{here}"
                );
            }
            if state.workouts == 40 && state.workouts_only {
                // The list scrolls in its box: the last workout is not laid out in view.
                let last = all(&app, "Send Workout 40", AccessibleRole::Checkbox);
                assert!(
                    last.iter().all(|e| e.absolute_position().y > pos.y),
                    "{here}: the last workout sits under Show codes or is not made"
                );
            }
        }

        let from_choice_to_buttons = |workouts: usize| {
            let (choice, _, make) = places[&workouts];
            make.0.y - choice.0.y
        };
        assert!(
            from_choice_to_buttons(0) <= from_choice_to_buttons(40),
            "{width}x{height}"
        );
        if !phone {
            assert!(
                from_choice_to_buttons(0) < from_choice_to_buttons(40) / 2.0,
                "{width}x{height}: no room is kept for a list that is not there"
            );
        }

        // Workouts only, all ticked: a tick, "None", "All" and "Show codes" reach the model.
        transfer.set_send_workouts_only(true);
        transfer.set_send_names(names(3));
        transfer.set_send_picked(ModelRc::new(VecModel::from(vec![true; 3])));
        transfer.set_send_can_make(true);
        settle();
        asked.borrow_mut().clear();
        one(&app, "Send Workout 2", AccessibleRole::Checkbox).invoke_accessible_default_action();
        one(&app, "None", AccessibleRole::Button).invoke_accessible_default_action();
        one(&app, "All", AccessibleRole::Button).invoke_accessible_default_action();
        one(&app, "Show codes", AccessibleRole::Button).invoke_accessible_default_action();
        settle();
        assert_eq!(
            *asked.borrow(),
            ["pick 1 false", "all false", "all true", "make"],
            "{width}x{height}"
        );
        transfer.set_send(TransferSend::Closed);
        settle();
    }

    // The workout library offers the same sheet with its own button.
    app.global::<Theme>().set_compact(false);
    window.set_size(slint::PhysicalSize::new(1545, 1100));
    app.window().set_size(LogicalSize::new(1545.0, 1100.0));
    app.global::<Nav>().set_page(Page::Workouts);
    settle();
    asked.borrow_mut().clear();
    let button = one(&app, "Send to another device", AccessibleRole::Button);
    assert_eq!(button.accessible_enabled(), Some(true));
    button.invoke_accessible_default_action();
    settle();
    assert_eq!(*asked.borrow(), ["library"]);
    transfer.set_send_offered(false);
    settle();
    assert!(all(&app, "Send to another device", AccessibleRole::Button).is_empty());
}
