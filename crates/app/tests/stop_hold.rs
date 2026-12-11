//! Hold-to-stop on the real run screen (safety rule: Stop is always on screen and needs a 1 s
//! hold): the generated UI with pointer and key events on mocked time, no driver.
//!
//! The hold is counted in the Stop button itself (`hold-stop-button.slint`), so this is the
//! test of its state machine: what completes a hold, what cancels it, and that nothing of one
//! press can complete another.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use fennecpace::ui::{AppWindow, Run, RunMode};
use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

/// The hold time of the safety rule.
const HOLD_MS: u64 = 1000;
/// By when a hold has completed: the button counts from its first tick (50 ms after the
/// press) and looks every 50 ms, so that a hold is never shorter than the hold time.
const DONE_MS: u64 = HOLD_MS + 100;

struct Rig {
    window: AppWindow,
    stops: Rc<Cell<u32>>,
    /// Centre of the Stop button.
    centre: LogicalPosition,
    /// Height of the Stop button.
    height: f32,
}

/// Lets `n` ms pass, in steps as an event loop would take them.
fn ms(n: u64) {
    let mut left = n;
    while left > 0 {
        let step = left.min(10);
        mock_elapsed_time(Duration::from_millis(step));
        left -= step;
    }
}

impl Rig {
    /// The run screen of a free run in a window of this size. Below 760 px wide it is the
    /// phone layout, with Stop at the right end of the control row at the bottom.
    fn new(width: f32, height: f32) -> Self {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().expect("window");
        window.window().set_size(LogicalSize::new(width, height));
        window.show().expect("shown");
        let stops = Rc::new(Cell::new(0));
        let run = window.global::<Run>();
        run.set_mode(RunMode::Free);
        let counter = Rc::clone(&stops);
        run.on_stop(move || counter.set(counter.get() + 1));
        mock_elapsed_time(Duration::from_millis(1));
        // Phone: the row is 64 high with 12 around it, Stop takes 36 % of its width.
        // Desktop: Stop is the last control of the right column.
        let (centre, stop_height) = if width < 760.0 {
            (
                LogicalPosition::new(width - 12.0 - 0.18 * (width - 24.0), height - 44.0),
                64.0,
            )
        } else {
            (LogicalPosition::new(width - 250.0, height - 78.0), 89.0)
        };
        Self {
            window,
            stops,
            centre,
            height: stop_height,
        }
    }

    fn phone() -> Self {
        Self::new(400.0, 900.0)
    }

    fn at(&self, dx: f32, dy: f32) -> LogicalPosition {
        LogicalPosition::new(self.centre.x + dx, self.centre.y + dy)
    }

    fn stops(&self) -> u32 {
        self.stops.get()
    }

    fn event(&self, event: WindowEvent) {
        self.window.window().dispatch_event(event);
    }

    fn press(&self, position: LogicalPosition) {
        self.event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
    }

    fn moved(&self, position: LogicalPosition) {
        self.event(WindowEvent::PointerMoved { position });
    }

    fn release(&self, position: LogicalPosition) {
        self.event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
    }
}

#[test]
fn a_full_hold_stops_exactly_once_and_not_before_the_hold_time() {
    let rig = Rig::phone();
    rig.press(rig.at(0.0, 0.0));
    ms(HOLD_MS);
    assert_eq!(rig.stops(), 0, "never shorter than the hold time");
    ms(DONE_MS - HOLD_MS);
    assert_eq!(rig.stops(), 1, "on the first press");
    // Kept down for long: still one Stop.
    ms(10_000);
    assert_eq!(rig.stops(), 1);
    rig.release(rig.at(0.0, 0.0));
    ms(5_000);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn a_release_before_the_hold_time_stops_nothing() {
    let rig = Rig::phone();
    rig.press(rig.at(0.0, 0.0));
    ms(HOLD_MS - 50);
    rig.release(rig.at(0.0, 0.0));
    ms(10_000);
    assert_eq!(rig.stops(), 0);
}

#[test]
fn short_presses_do_not_add_up() {
    let rig = Rig::phone();
    for _ in 0..20 {
        rig.press(rig.at(0.0, 0.0));
        ms(400);
        rig.release(rig.at(0.0, 0.0));
        ms(30);
    }
    assert_eq!(rig.stops(), 0);
}

#[test]
fn a_press_right_after_a_release_starts_from_zero() {
    let rig = Rig::phone();
    rig.press(rig.at(0.0, 0.0));
    ms(HOLD_MS - 50);
    // Released and pressed again before the UI took another turn: the second press must not
    // inherit the first one's time.
    rig.release(rig.at(0.0, 0.0));
    rig.press(rig.at(0.0, 0.0));
    ms(HOLD_MS - 50);
    assert_eq!(rig.stops(), 0, "a new press is a new hold");
    ms(150);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn a_hold_whose_release_never_arrives_leaves_nothing_for_a_later_tap() {
    let rig = Rig::phone();
    rig.press(rig.at(0.0, 0.0));
    // No release arrives. As far as the app can tell the button is held: it stops, once.
    ms(60_000);
    assert_eq!(rig.stops(), 1);
    // The next press arrives without the release in between. It is a new hold from zero: a
    // short one stops nothing.
    rig.press(rig.at(0.0, 0.0));
    ms(300);
    rig.release(rig.at(0.0, 0.0));
    ms(10_000);
    assert_eq!(rig.stops(), 1, "a tap after a stale hold is not a Stop");
    // And a full one stops.
    rig.press(rig.at(0.0, 0.0));
    ms(DONE_MS);
    assert_eq!(rig.stops(), 2);
}

#[test]
fn a_finger_that_moves_on_or_near_the_button_keeps_holding() {
    let rig = Rig::phone();
    rig.press(rig.at(-40.0, -20.0));
    for step in 1..=10u8 {
        ms(DONE_MS / 10);
        let d = f32::from(step);
        // Across the button and a little below its edge.
        rig.moved(rig.at(-40.0 + 8.0 * d, -20.0 + 6.0 * d));
    }
    ms(20);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn a_finger_that_leaves_the_button_by_far_cancels_until_it_is_lifted() {
    let rig = Rig::phone();
    rig.press(rig.at(0.0, 0.0));
    ms(500);
    rig.moved(rig.at(0.0, -4.0 * rig.height));
    ms(2_000);
    assert_eq!(rig.stops(), 0, "left: no hold");
    // Coming back without lifting does not start a hold.
    rig.moved(rig.at(0.0, 0.0));
    ms(2_000);
    assert_eq!(rig.stops(), 0);
    rig.release(rig.at(0.0, 0.0));
    // A new press does.
    rig.press(rig.at(0.0, 0.0));
    ms(DONE_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn screen_updates_during_the_hold_do_not_restart_it() {
    let rig = Rig::phone();
    let run = rig.window.global::<Run>();
    rig.press(rig.at(0.0, 0.0));
    for second in 0..22 {
        ms(50);
        let mut telemetry = run.get_telemetry();
        telemetry.live = true;
        telemetry.elapsed_s = second;
        telemetry.speed = 800 + second;
        run.set_telemetry(telemetry);
        // The button's own texts change too.
        run.set_stop_latched(second % 2 == 0);
        run.set_stopping(second % 3 == 0);
    }
    assert_eq!(rig.stops(), 1);
}

#[test]
fn a_second_finger_ends_the_hold_and_the_next_press_starts_over() {
    // Slint turns a second finger on the screen into a release of the first one.
    let rig = Rig::phone();
    rig.press(rig.at(0.0, 0.0));
    ms(700);
    rig.release(rig.at(0.0, 0.0));
    ms(2_000);
    assert_eq!(rig.stops(), 0);
    rig.press(rig.at(0.0, 0.0));
    ms(HOLD_MS);
    assert_eq!(rig.stops(), 0);
    ms(DONE_MS - HOLD_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn stop_works_while_a_stop_is_being_carried_out() {
    let rig = Rig::phone();
    rig.window.global::<Run>().set_stopping(true);
    ms(10);
    rig.press(rig.at(0.0, 0.0));
    ms(DONE_MS);
    assert_eq!(
        rig.stops(),
        1,
        "a second Stop means now: it must get through"
    );
}

#[test]
fn stop_stays_in_the_window_of_a_short_phone() {
    // The smallest window the app allows. The run content does not fit it; Stop must.
    let rig = Rig::new(360.0, 600.0);
    let run = rig.window.global::<Run>();
    let mut telemetry = run.get_telemetry();
    telemetry.live = true;
    run.set_telemetry(telemetry);
    ms(10);
    rig.press(rig.at(0.0, 0.0));
    ms(DONE_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn a_full_hold_stops_on_the_desktop_layout() {
    let rig = Rig::new(1280.0, 800.0);
    rig.press(rig.at(0.0, 0.0));
    ms(HOLD_MS);
    assert_eq!(rig.stops(), 0);
    ms(DONE_MS - HOLD_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn holding_the_s_key_stops_once_and_a_short_press_does_not() {
    let rig = Rig::new(1280.0, 800.0);
    let key = || slint::SharedString::from("s");
    rig.event(WindowEvent::KeyPressed { text: key() });
    ms(600);
    rig.event(WindowEvent::KeyReleased { text: key() });
    ms(5_000);
    assert_eq!(rig.stops(), 0);

    rig.event(WindowEvent::KeyPressed { text: key() });
    for _ in 0..30 {
        ms(50);
        rig.event(WindowEvent::KeyPressRepeated { text: key() });
    }
    assert_eq!(rig.stops(), 1);
    rig.event(WindowEvent::KeyReleased { text: key() });
    ms(1_000);
    assert_eq!(rig.stops(), 1);
}
