//! The "Send to another device" sheet keeps its controls in place: the switch "Turn pages by
//! itself", the pager row (Back, "Code 1 of 3", Next) and Close stand where they stand in every
//! state, with several codes turning or not, with one code (the switch there and disabled),
//! too much for codes and no code. Its switch and Back / Next reach the model's callbacks.
//! Headless with the software renderer, on a phone and on a desktop.
//!
//! One test: one platform per process.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::rc::Rc;

use fennecpace::ui::{AppWindow, Nav, Page, PhoneTransfer, Theme, TransferSend};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

/// A phone held upright and a desktop window.
const SIZES: [(u32, u32, bool); 2] = [(360, 900, true), (1545, 1100, false)];

const SWITCH: &str = "Turn pages by itself";

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(Rc::clone(&self.0) as Rc<dyn WindowAdapter>)
    }
}

fn settle() {
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
    }
}

fn one(app: &AppWindow, label: &str, role: AccessibleRole) -> ElementHandle {
    let mut found: Vec<_> = ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(role))
        .collect();
    assert_eq!(found.len(), 1, "{label:?}: {} found", found.len());
    found.remove(0)
}

fn at(element: &ElementHandle) -> (LogicalPosition, LogicalSize) {
    (element.absolute_position(), element.size())
}

/// One state of the sheet: what the model would set.
struct State {
    name: &'static str,
    stage: TransferSend,
    page: i32,
    pages: i32,
    can_turn: bool,
    turning: bool,
}

const STATES: [State; 5] = [
    State {
        name: "three codes, turning",
        stage: TransferSend::Codes,
        page: 2,
        pages: 3,
        can_turn: true,
        turning: true,
    },
    State {
        name: "three codes, by hand",
        stage: TransferSend::Codes,
        page: 3,
        pages: 3,
        can_turn: true,
        turning: false,
    },
    State {
        name: "one code",
        stage: TransferSend::Codes,
        page: 1,
        pages: 1,
        can_turn: false,
        turning: false,
    },
    State {
        name: "too much",
        stage: TransferSend::TooMuch,
        page: 0,
        pages: 0,
        can_turn: false,
        turning: false,
    },
    State {
        name: "no code",
        stage: TransferSend::Failed,
        page: 0,
        pages: 0,
        can_turn: false,
        turning: false,
    },
];

#[test]
fn the_send_sheet_keeps_its_switch_pager_and_close_in_every_state() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    app.global::<Nav>().set_page(Page::Settings);
    let transfer = app.global::<PhoneTransfer>();
    transfer.set_send_offered(true);
    transfer.set_receive_offered(true);
    transfer.set_send_contents("Settings with pace and heart-rate zones, and 3 workouts.".into());
    transfer.set_send_message("Your settings and workouts need too many codes.".into());
    let asked = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&asked);
    transfer.on_turn_codes(move |on| log.borrow_mut().push(format!("turn {on}")));
    let log = Rc::clone(&asked);
    transfer.on_next_code(move || log.borrow_mut().push("next".to_owned()));
    let log = Rc::clone(&asked);
    transfer.on_previous_code(move || log.borrow_mut().push("back".to_owned()));

    for (width, height, phone) in SIZES {
        app.global::<Theme>().set_compact(phone);
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));

        let mut switch_at = None;
        let mut close_at = None;
        let mut back_at = None;
        for state in &STATES {
            transfer.set_send(state.stage);
            transfer.set_send_page(state.page);
            transfer.set_send_pages(state.pages);
            transfer.set_send_can_turn(state.can_turn);
            transfer.set_send_turning(state.turning);
            settle();
            let here = format!("{width}x{height}, {}", state.name);

            let switch = one(&app, SWITCH, AccessibleRole::Switch);
            assert_eq!(
                switch.accessible_enabled(),
                Some(state.can_turn),
                "{here}: the switch works only where pages can turn"
            );
            assert_eq!(
                switch.accessible_checked(),
                Some(state.turning),
                "{here}: the switch shows the turning"
            );
            let close = one(&app, "Close", AccessibleRole::Button);
            assert_eq!(*switch_at.get_or_insert(at(&switch)), at(&switch), "{here}");
            assert_eq!(*close_at.get_or_insert(at(&close)), at(&close), "{here}");
            if state.stage != TransferSend::TooMuch {
                let back = one(&app, "Back", AccessibleRole::Button);
                assert_eq!(*back_at.get_or_insert(at(&back)), at(&back), "{here}");
            }
        }

        // Several codes, turning: the switch off asks the model to stop; Back and Next by
        // hand reach the model, which switches the turning off itself.
        transfer.set_send(TransferSend::Codes);
        transfer.set_send_page(2);
        transfer.set_send_pages(3);
        transfer.set_send_can_turn(true);
        transfer.set_send_turning(true);
        settle();
        asked.borrow_mut().clear();
        one(&app, SWITCH, AccessibleRole::Switch).invoke_accessible_default_action();
        one(&app, "Next", AccessibleRole::Button).invoke_accessible_default_action();
        one(&app, "Back", AccessibleRole::Button).invoke_accessible_default_action();
        settle();
        assert_eq!(
            *asked.borrow(),
            ["turn false", "next", "back"],
            "{width}x{height}"
        );
        transfer.set_send(TransferSend::Closed);
        settle();
    }
}
