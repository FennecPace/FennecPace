//! A phone's on-screen keyboard lies over the window: every sheet with a text field moves up, so
//! what is being typed stays in view, and comes back down when the keyboard closes. The window
//! alone, without a model.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace::ui::{
    AppWindow, Nav, PaceZoneRow, Page, PhoneTransfer, Settings, ShareRow, TransferReceive,
    WorkoutShare,
};
use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle as _, LogicalPosition, LogicalSize, ModelRc, VecModel};

const WIDTH: f32 = 360.0;
const HEIGHT: f32 = 720.0;
const KEYBOARD_TOP: f32 = 420.0;

fn keyboard(w: &AppWindow, open: bool) {
    let (top, height) = if open {
        (KEYBOARD_TOP, HEIGHT - KEYBOARD_TOP)
    } else {
        (0.0, 0.0)
    };
    w.window().set_virtual_keyboard(
        LogicalPosition::new(0.0, top),
        LogicalSize::new(if open { WIDTH } else { 0.0 }, height),
        i_slint_core::InternalToken,
    );
    slint::platform::update_timers_and_animations();
}

/// Upper and lower edge of the shown element with this label.
fn edges(w: &AppWindow, label: &str) -> (f32, f32) {
    let field = ElementHandle::find_by_accessible_label(w, label)
        .find(|e| e.size().width > 0.0)
        .unwrap_or_else(|| unreachable!("no \"{label}\""));
    let top = field.absolute_position().y;
    (top, top + field.size().height)
}

#[test]
fn every_field_of_a_sheet_stands_above_the_keyboard() {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.window().set_size(LogicalSize::new(WIDTH, HEIGHT));
    w.show().expect("shown");
    slint::platform::update_timers_and_animations();
    let nav = w.global::<Nav>();
    let settings = w.global::<Settings>();
    let share = w.global::<WorkoutShare>();
    let transfer = w.global::<PhoneTransfer>();

    let mut hidden = Vec::new();
    let mut check = |sheet: &str, labels: &[&str]| {
        slint::platform::update_timers_and_animations();
        let before: Vec<_> = labels.iter().map(|l| edges(&w, l)).collect();
        keyboard(&w, true);
        for label in labels {
            let (top, bottom) = edges(&w, label);
            if top < 0.0 || bottom > KEYBOARD_TOP {
                hidden.push(format!("{sheet}, {label}: {top} to {bottom}"));
            }
        }
        keyboard(&w, false);
        let after: Vec<_> = labels.iter().map(|l| edges(&w, l)).collect();
        assert_eq!(before, after, "{sheet}: back in its place");
    };

    nav.set_page(Page::Workouts);
    share.set_zwift_pace("4:20".into());
    share.set_zwift_pace_note("The same pace as in your Zwift profile.".into());
    share.set_format_title("“Anaerobic intervals” to Zwift".into());
    share.set_format_zwo(true);
    share.set_format_open(true);
    share.set_format_only_zwo(true);
    check("Zwift export", &["Zwift pace"]);
    share.set_format_only_zwo(false);
    share.set_format_note("Steps without an end become 5 minutes long.".into());
    check("Export", &["Zwift pace"]);
    share.set_format_open(false);

    share.set_rows(ModelRc::new(VecModel::from(vec![ShareRow {
        original: "Hills".into(),
        name: "Hills".into(),
        importable: true,
        ticked: true,
        ..ShareRow::default()
    }])));
    share.set_review_open(true);
    check("Import", &["Name of Hills"]);
    share.set_review_zwo(true);
    check("Zwift import", &["Zwift pace"]);
    share.set_review_open(false);

    nav.set_page(Page::Settings);
    settings.set_pace_zones(ModelRc::new(VecModel::from(vec![PaceZoneRow::default()])));
    settings.set_pace_edit(0);
    check(
        "Pace zone",
        &["Zone name", "Slow end of the zone", "Fast end of the zone"],
    );
    settings.set_pace_edit(-1);
    nav.set_quick_buttons(true);
    check("Quick buttons", &["Selected speed"]);
    nav.set_quick_buttons(false);

    transfer.set_receive(TransferReceive::Open);
    check("Receive", &["Or paste the link of a code"]);
    transfer.set_receive(TransferReceive::Closed);

    assert!(hidden.is_empty(), "behind the keyboard: {hidden:#?}");
}
