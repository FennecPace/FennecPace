//! The questions of the Settings page go with the page: left open they would stand there on the
//! return. The import a device transfer offers opens its question together with the page and
//! keeps it. Also here: a zone's limit offers only the steps it can take, and the sheets of the
//! device transfer stand at the bottom of a phone.
//! The window alone, without a model.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::rc::Rc;

use fennecpace::ui::{
    AppWindow, HrZone, MuteConfirm, Nav, Page, PhoneTransfer, Run, RunMode, Settings,
    TransferReceive, TransferSend, YourData,
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle as _, LogicalSize, ModelRc, VecModel};

fn window(width: f32, height: f32) -> AppWindow {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.window().set_size(LogicalSize::new(width, height));
    w.show().expect("shown");
    w.global::<Run>().set_mode(RunMode::None);
    settle();
    w
}

fn settle() {
    slint::platform::update_timers_and_animations();
}

fn models<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// Bottom edge of the sheet with this title.
fn sheet_bottom(w: &AppWindow, title: &str) -> f32 {
    settle();
    let sheet = ElementHandle::find_by_accessible_label(w, title)
        .find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox))
        .expect("the sheet");
    sheet.absolute_position().y + sheet.size().height
}

#[test]
fn leaving_the_page_answers_its_questions_with_no() {
    let w = window(1536.0, 864.0);
    let answers = Rc::new(RefCell::new(Vec::new()));
    let note = |what: &'static str| {
        let answers = Rc::clone(&answers);
        move || answers.borrow_mut().push(what)
    };
    let (nav, settings, data) = (
        w.global::<Nav>(),
        w.global::<Settings>(),
        w.global::<YourData>(),
    );
    settings.on_keep_cue(note("keep cue"));
    data.on_cancel_import(note("no import"));
    data.on_cancel_import_choice(note("no file"));

    let open = |cue, confirm, choose| {
        settings.set_mute_confirm(MuteConfirm {
            visible: cue,
            ..MuteConfirm::default()
        });
        data.set_confirm_open(confirm);
        data.set_choose_open(choose);
        settle();
    };
    for (state, answer) in [
        ((true, false, false), "keep cue"),
        ((false, true, false), "no import"),
        ((false, false, true), "no file"),
    ] {
        nav.set_page(Page::Settings);
        settle();
        open(state.0, state.1, state.2);
        assert!(answers.take().is_empty());
        nav.set_page(Page::History);
        settle();
        assert_eq!(answers.take(), [answer]);
        open(false, false, false);
    }
    // Nothing open: nothing is answered.
    nav.set_page(Page::Settings);
    settle();
    nav.set_page(Page::Devices);
    settle();
    assert!(answers.take().is_empty());
    // A run takes the page away too.
    nav.set_page(Page::Settings);
    open(false, true, false);
    w.global::<Run>().set_mode(RunMode::Free);
    settle();
    assert_eq!(answers.take(), ["no import"]);
}

#[test]
fn a_device_transfer_keeps_the_question_it_opens_with_the_page() {
    let w = window(412.0, 915.0);
    let cancelled = Rc::new(RefCell::new(0));
    let count = Rc::clone(&cancelled);
    let data = w.global::<YourData>();
    data.on_cancel_import(move || *count.borrow_mut() += 1);
    for from in [Page::Devices, Page::Workouts, Page::History, Page::Settings] {
        data.set_confirm_open(false);
        w.global::<Nav>().set_page(from);
        w.global::<PhoneTransfer>()
            .set_receive(TransferReceive::Reading);
        settle();
        // As the binding hands over one new state of the model: the question, then the page.
        data.set_confirm_open(true);
        w.global::<PhoneTransfer>()
            .set_receive(TransferReceive::Closed);
        w.global::<Nav>().set_page(Page::Settings);
        settle();
        settle();
        assert_eq!(*cancelled.borrow(), 0, "from {from:?}");
        assert!(
            ElementHandle::find_by_accessible_label(&w, "Import this data?")
                .next()
                .is_some(),
            "from {from:?}"
        );
    }
}

#[test]
fn a_zone_limit_offers_only_the_steps_it_can_take() {
    let w = window(1536.0, 864.0);
    let settings = w.global::<Settings>();
    settings.set_heart_rate_sensors(true);
    settings.set_hr_zones_enabled(true);
    // Zone 1 is one beat wide, and so are zones 3 and 5 above their neighbours.
    settings.set_hr_zones(models(
        [(100, 100), (101, 130), (131, 131), (132, 189), (190, 190)]
            .into_iter()
            .zip(1..)
            .map(|((low, high), number)| HrZone {
                number,
                low,
                high,
                name: "Zone".into(),
            })
            .collect(),
    ));
    w.global::<Nav>().set_page(Page::Settings);
    settings.set_page_tab(2);
    settle();
    let on = |what: &str, zone: i32| {
        ElementHandle::find_by_accessible_label(&w, &format!("{what} Upper limit of zone {zone}"))
            .next()
            .expect("the button")
            .accessible_enabled()
            == Some(true)
    };
    let steps = |zone: i32| (on("Decrease", zone), on("Increase", zone));
    assert_eq!(steps(1), (false, true));
    assert_eq!(steps(2), (true, false));
    assert_eq!(steps(3), (false, true));
    assert_eq!(steps(4), (true, false));
}

#[test]
fn the_transfer_sheets_stand_at_the_bottom_of_a_phone() {
    let w = window(412.0, 915.0);
    let transfer = w.global::<PhoneTransfer>();
    w.global::<Nav>().set_page(Page::Settings);
    transfer.set_receive(TransferReceive::Open);
    let receive = sheet_bottom(&w, "Receive from another device");
    assert!(receive > 890.0, "{receive}");
    transfer.set_receive(TransferReceive::Closed);
    transfer.set_send(TransferSend::Choose);
    assert_eq!(sheet_bottom(&w, "Send to another device"), receive);
}
