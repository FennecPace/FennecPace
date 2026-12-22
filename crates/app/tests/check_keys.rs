//! The keyboard in the two screens that cover a page: "Check my treadmill" and the replay of a
//! run. During the belt test holding S stops as on the run screen, and neither Escape nor the
//! phone's Back leaves it; outside it Escape does what the screen's own button does. The window
//! alone on mocked time, without a model: what it would ask for is counted.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use fennecpace::ui::{
    AppWindow, Check, CheckStage, CloseAsk, CloseConfirm, History, Nav, Notices, Page, ReplayView,
    Run, RunMode,
};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle as _, LogicalPosition, LogicalSize, SharedString};

struct Rig {
    window: AppWindow,
    asked: Rc<RefCell<Vec<&'static str>>>,
}

/// Lets `n` ms pass, in steps as an event loop would take them.
fn ms(n: u64) {
    for _ in 0..n / 10 {
        mock_elapsed_time(Duration::from_millis(10));
    }
}

impl Rig {
    fn new(width: f32, height: f32) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().expect("window");
        window.window().set_size(LogicalSize::new(width, height));
        window.show().expect("shown");
        window.global::<Run>().set_mode(RunMode::None);
        let asked = Rc::new(RefCell::new(Vec::new()));
        let note = |what: &'static str| {
            let asked = Rc::clone(&asked);
            move || asked.borrow_mut().push(what)
        };
        let check = window.global::<Check>();
        check.on_cancel(note("cancel"));
        check.on_close(note("close"));
        check.on_cancel_control_test(note("not now"));
        window.global::<Run>().on_stop(note("stop"));
        window.global::<History>().on_replay_close(note("replay"));
        Self { window, asked }
    }

    /// The check at this stage; a run is open while the belt is under test.
    fn stage(&self, stage: CheckStage) {
        self.window
            .global::<Run>()
            .set_mode(if stage == CheckStage::Testing {
                RunMode::Free
            } else {
                RunMode::None
            });
        let check = self.window.global::<Check>();
        check.set_open(true);
        check.set_stage(stage);
        ms(20);
    }

    fn event(&self, event: WindowEvent) {
        self.window.window().dispatch_event(event);
    }

    fn down(&self, text: impl Into<SharedString>) {
        self.event(WindowEvent::KeyPressed { text: text.into() });
    }

    fn up(&self, text: impl Into<SharedString>) {
        self.event(WindowEvent::KeyReleased { text: text.into() });
    }

    fn escape(&self) {
        self.down(char::from(Key::Escape));
        self.up(char::from(Key::Escape));
        ms(20);
    }

    /// What was asked for since the last look.
    fn asked(&self) -> Vec<&'static str> {
        self.asked.take()
    }

    fn there(&self, label: &str) -> bool {
        ElementHandle::find_by_accessible_label(&self.window, label)
            .next()
            .is_some()
    }
}

#[test]
fn holding_s_stops_the_belt_test_once_and_a_short_press_does_not() {
    let rig = Rig::new(1536.0, 864.0);
    for (width, height) in [(1536.0, 864.0), (412.0, 915.0)] {
        rig.window
            .window()
            .set_size(LogicalSize::new(width, height));
        rig.window.global::<Check>().set_test_stopping(false);
        // From the question: its sheet had the keyboard.
        rig.stage(CheckStage::TestConfirm);
        rig.stage(CheckStage::Testing);
        rig.down("s");
        ms(600);
        rig.up("s");
        ms(5_000);
        assert_eq!(rig.asked(), [""; 0], "a short press, {width}");

        rig.down("S");
        ms(1_000);
        assert_eq!(rig.asked(), [""; 0], "never before the hold time, {width}");
        ms(5_000);
        assert_eq!(rig.asked(), ["stop"], "once a hold, {width}");
        rig.up("S");

        // A Stop is being carried out: the button says so, and another hold asks again.
        rig.window.global::<Check>().set_test_stopping(true);
        ms(20);
        assert!(rig.there("Stopping"), "{width}");
        rig.down("s");
        ms(1_200);
        rig.up("s");
        assert_eq!(rig.asked(), ["stop"], "{width}");
    }
}

#[test]
fn a_hold_of_s_ends_with_the_focus_and_with_the_test() {
    let rig = Rig::new(1536.0, 864.0);
    rig.stage(CheckStage::Testing);
    rig.down("s");
    ms(600);
    // Another window comes to the front: the release never arrives here.
    rig.event(WindowEvent::WindowActiveChanged(false));
    ms(5_000);
    assert_eq!(rig.asked(), [""; 0]);
    rig.event(WindowEvent::WindowActiveChanged(true));
    ms(5_000);
    assert_eq!(rig.asked(), [""; 0], "nothing is left of the hold");
    rig.down("s");
    ms(1_200);
    rig.up("s");
    assert_eq!(rig.asked(), ["stop"], "the keyboard is back");

    // S is still down as the test ends: the next test does not start with a hold.
    rig.down("s");
    ms(300);
    rig.stage(CheckStage::Result);
    rig.stage(CheckStage::Testing);
    ms(5_000);
    assert_eq!(rig.asked(), [""; 0]);
}

#[test]
fn s_still_stops_under_the_close_sheet_of_the_test() {
    let rig = Rig::new(1536.0, 864.0);
    rig.stage(CheckStage::Testing);
    let ask = |slows_only| {
        rig.window.global::<Notices>().set_close(CloseConfirm {
            visible: true,
            ask: CloseAsk::StopAndQuit,
            slows_only,
            ..CloseConfirm::default()
        });
        ms(20);
        ElementHandle::find_by_accessible_label(&rig.window, "End the test and quit?")
            .next()
            .and_then(|sheet| sheet.accessible_description())
            .expect("the close sheet")
    };
    assert!(ask(false).starts_with("The belt is stopped, then FennecPace closes."));
    let slowed = ask(true);
    assert!(slowed.starts_with("FennecPace cannot stop this treadmill."));
    assert!(!slowed.contains("run is saved"), "a test saves no run");
    rig.down("s");
    ms(1_200);
    rig.up("s");
    assert_eq!(rig.asked(), ["stop"]);
}

#[test]
fn escape_and_back_never_leave_the_belt_test() {
    let rig = Rig::new(1536.0, 864.0);
    rig.stage(CheckStage::Testing);
    rig.escape();
    assert!(!rig.window.invoke_go_back());
    assert_eq!(rig.asked(), [""; 0]);
    assert!(rig.there("Stop"));
}

#[test]
fn escape_is_the_checks_own_way_out_outside_the_belt_test() {
    let rig = Rig::new(1536.0, 864.0);
    for (stage, what) in [
        (CheckStage::Connecting, "cancel"),
        (CheckStage::Listening, "cancel"),
        (CheckStage::TestConnecting, "not now"),
        (CheckStage::TestConfirm, "not now"),
        // After the question and after the test the keyboard is back in the screen.
        (CheckStage::Result, "close"),
        (CheckStage::Failed, "close"),
    ] {
        rig.stage(stage);
        rig.escape();
        assert_eq!(rig.asked(), [what], "Escape, {stage:?}");
        assert!(rig.window.invoke_go_back());
        assert_eq!(rig.asked(), [what], "Back, {stage:?}");
    }
    rig.stage(CheckStage::Testing);
    rig.stage(CheckStage::Result);
    rig.escape();
    assert_eq!(rig.asked(), ["close"], "after the test");
}

#[test]
fn nothing_behind_the_check_takes_the_wheel_or_the_keyboard() {
    // A low window: the Settings page scrolls.
    let rig = Rig::new(1024.0, 640.0);
    rig.window.global::<Nav>().set_page(Page::Settings);
    ms(20);
    let units = || {
        ElementHandle::find_by_accessible_label(&rig.window, "Units")
            .next()
            .expect("the first row")
            .absolute_position()
            .y
    };
    let wheel = || {
        rig.event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(600.0, 400.0),
            delta_x: 0.0,
            delta_y: -60.0,
        });
        ms(500);
    };
    let before = units();
    wheel();
    let scrolled = units();
    assert!(scrolled < before, "the page scrolls by itself");

    rig.stage(CheckStage::Failed);
    wheel();
    assert_eq!(units(), scrolled);
    // Tab goes round in the screen: its only control is Close.
    for _ in 0..12 {
        rig.down(char::from(Key::Tab));
        rig.up(char::from(Key::Tab));
    }
    rig.down(char::from(Key::Return));
    rig.up(char::from(Key::Return));
    let asked = rig.asked();
    assert!(asked.iter().all(|what| *what == "close"), "{asked:?}");
}

#[test]
fn escape_closes_the_replay_after_its_speed_sheet() {
    let rig = Rig::new(1536.0, 864.0);
    let nav = rig.window.global::<Nav>();
    nav.set_page(Page::History);
    rig.window.global::<History>().set_replay(ReplayView {
        open: true,
        rate: 100,
        ..ReplayView::default()
    });
    ms(20);
    nav.set_replay_speed(true);
    ms(20);
    rig.escape();
    assert!(!nav.get_replay_speed(), "the sheet first");
    assert_eq!(rig.asked(), [""; 0]);
    rig.escape();
    assert_eq!(
        rig.asked(),
        ["replay"],
        "the keyboard is back in the replay"
    );
}
