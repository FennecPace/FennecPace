//! Hold-to-stop on the real run screen (safety rule: Stop is always on screen and needs a 1 s
//! hold): the generated UI with pointer and key events on mocked time, no driver.
//!
//! The hold is counted in the Stop button itself (`hold-stop-button.slint`), so this is the
//! test of its state machine: what completes a hold, what cancels it, and that nothing of one
//! press can complete another.
//!
//! The last part is Stop with several fingers on a touch screen: touch points as a touch
//! screen's backend hands them to the toolkit, first as they are (which shows what the toolkit
//! does with a second finger), then through the phone app's filter
//! (`fennecpace::stop_touch`), fed by the place the button itself tells.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use fennecpace::stop_touch::{Phase, StopArea, StopTouchFilter, Touch};
use fennecpace::ui::{AppWindow, Run, RunMode, StopTouch};
use i_slint_backend_testing::mock_elapsed_time;
use i_slint_core::input::TouchPhase;
use i_slint_core::platform::InternalEvent;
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
    /// The phone app's filter, told the place of the Stop button by the button, as in the
    /// app (`guard_stop` in `crates/app-android`).
    filter: Rc<RefCell<StopTouchFilter>>,
    /// The place the button told last.
    area: Rc<Cell<Option<StopArea>>>,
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
        let filter = Rc::new(RefCell::new(StopTouchFilter::default()));
        let area = Rc::new(Cell::new(None));
        let (placed, told) = (Rc::clone(&filter), Rc::clone(&area));
        window
            .global::<StopTouch>()
            .on_area(move |x, y, width, height, slack| {
                let area = StopArea {
                    x,
                    y,
                    width,
                    height,
                    slack,
                };
                told.set(Some(area));
                placed.borrow_mut().set_area(Some(area));
            });
        window.window().set_size(LogicalSize::new(width, height));
        window.show().expect("shown");
        let stops = Rc::new(Cell::new(0));
        let run = window.global::<Run>();
        run.set_mode(RunMode::Free);
        let counter = Rc::clone(&stops);
        run.on_stop(move || counter.set(counter.get() + 1));
        mock_elapsed_time(Duration::from_millis(1));
        // Phone: the row is 64 high, 16 from the sides and 12 from the bottom; Stop takes 36 % of its width.
        // Desktop: Stop is the last control of the right column.
        let (centre, stop_height) = if width < 760.0 {
            (
                LogicalPosition::new(width - 16.0 - 0.18 * (width - 32.0), height - 44.0),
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
            filter,
            area,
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

    /// One touch point straight into the toolkit, as a touch screen's backend dispatches it.
    fn raw_touch(&self, touch: Touch) {
        self.event(WindowEvent::internal(InternalEvent::Touch {
            id: touch.id,
            position: i_slint_core::lengths::LogicalPoint::new(touch.x, touch.y),
            phase: match touch.phase {
                Phase::Down => TouchPhase::Started,
                Phase::Move => TouchPhase::Moved,
                Phase::Up => TouchPhase::Ended,
                Phase::Cancel => TouchPhase::Cancelled,
            },
            event_time: None,
            history: Default::default(),
        }));
    }

    /// One touch point as on the phone: through the filter, then into the toolkit.
    fn touch(&self, id: i32, phase: Phase, position: LogicalPosition) {
        let touch = Touch {
            id,
            x: position.x,
            y: position.y,
            phase,
        };
        let passed = self.filter.borrow_mut().feed(touch);
        for touch in passed {
            self.raw_touch(touch);
        }
    }

    /// The same without the filter: what the toolkit alone makes of it.
    fn unfiltered(&self, id: i32, phase: Phase, position: LogicalPosition) {
        self.raw_touch(Touch {
            id,
            x: position.x,
            y: position.y,
            phase,
        });
    }

    /// A place far from every control of the phone's run screen row: the header.
    fn elsewhere(&self) -> LogicalPosition {
        LogicalPosition::new(40.0, 120.0)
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

// ------------------------------------------------- several fingers on a touch screen

#[test]
fn the_stop_button_tells_its_place() {
    let rig = Rig::phone();
    let area = rig.area.get().expect("the button told its place");
    // Around the centre the other tests press, and of the height they assume.
    assert!(
        (area.x + area.width / 2.0 - rig.centre.x).abs() < 2.0,
        "{area:?}"
    );
    assert!(
        (area.y + area.height / 2.0 - rig.centre.y).abs() < 2.0,
        "{area:?}"
    );
    assert!((area.height - rig.height).abs() < 1.0, "{area:?}");
    assert!(area.width > 100.0, "{area:?}");
    assert!(area.slack >= area.height / 2.0, "{area:?}");
}

#[test]
fn the_stop_button_tells_its_place_again_when_the_window_changes() {
    let rig = Rig::phone();
    let before = rig.area.get().expect("told");
    // The phone is turned (still the phone layout: below 760 wide).
    rig.window.window().set_size(LogicalSize::new(700.0, 400.0));
    ms(20);
    let after = rig.area.get().expect("told");
    assert_ne!(before, after);
    assert!(
        after.x + after.width <= 700.0 && after.y + after.height <= 400.0,
        "{after:?}"
    );
    // A hold at the new place stops.
    let centre = LogicalPosition::new(after.x + after.width / 2.0, after.y + after.height / 2.0);
    rig.touch(0, Phase::Down, rig.elsewhere());
    rig.touch(1, Phase::Down, centre);
    ms(DONE_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn the_toolkit_alone_ends_the_hold_when_a_second_finger_comes_down() {
    // What the filter is for. Should this test fail after a new version of the toolkit, the
    // toolkit has learnt to keep a press through a second finger: look at the filter again.
    let rig = Rig::phone();
    rig.unfiltered(0, Phase::Down, rig.at(0.0, 0.0));
    ms(700);
    rig.unfiltered(1, Phase::Down, rig.elsewhere());
    ms(2_000);
    assert_eq!(rig.stops(), 0, "the toolkit released the first finger");
}

#[test]
fn the_toolkit_alone_ignores_stop_pressed_as_the_second_finger() {
    let rig = Rig::phone();
    rig.unfiltered(0, Phase::Down, rig.elsewhere());
    rig.unfiltered(1, Phase::Down, rig.at(0.0, 0.0));
    ms(5_000);
    assert_eq!(rig.stops(), 0, "the toolkit pressed nothing");
}

#[test]
fn one_finger_through_the_filter_holds_as_ever() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.at(0.0, 0.0));
    ms(HOLD_MS);
    assert_eq!(rig.stops(), 0, "never shorter than the hold time");
    ms(DONE_MS - HOLD_MS);
    assert_eq!(rig.stops(), 1);
    rig.touch(0, Phase::Up, rig.at(0.0, 0.0));
    // A short one stops nothing, and one that leaves the button by far neither.
    rig.touch(0, Phase::Down, rig.at(0.0, 0.0));
    ms(HOLD_MS - 50);
    rig.touch(0, Phase::Up, rig.at(0.0, 0.0));
    ms(5_000);
    rig.touch(0, Phase::Down, rig.at(0.0, 0.0));
    ms(300);
    rig.touch(0, Phase::Move, rig.at(0.0, -4.0 * rig.height));
    rig.touch(0, Phase::Move, rig.at(0.0, 0.0));
    ms(5_000);
    rig.touch(0, Phase::Up, rig.at(0.0, 0.0));
    assert_eq!(rig.stops(), 1);
}

#[test]
fn other_fingers_do_not_end_or_restart_the_hold() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.at(0.0, 0.0));
    ms(300);
    // A second finger comes down, moves and lifts; a third and a fourth come and stay.
    rig.touch(1, Phase::Down, rig.elsewhere());
    ms(100);
    rig.touch(1, Phase::Move, LogicalPosition::new(200.0, 400.0));
    ms(100);
    rig.touch(1, Phase::Up, LogicalPosition::new(200.0, 400.0));
    ms(100);
    rig.touch(2, Phase::Down, LogicalPosition::new(100.0, 500.0));
    rig.touch(1, Phase::Down, rig.elsewhere());
    ms(100);
    rig.touch(0, Phase::Move, rig.at(3.0, -2.0));
    assert_eq!(rig.stops(), 0, "700 ms so far");
    ms(DONE_MS - 700);
    assert_eq!(
        rig.stops(),
        1,
        "one second after the first finger came down, not later"
    );
    rig.touch(2, Phase::Up, LogicalPosition::new(100.0, 500.0));
    rig.touch(0, Phase::Up, rig.at(3.0, -2.0));
    rig.touch(1, Phase::Up, rig.elsewhere());
    ms(5_000);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn stop_pressed_as_the_second_finger_stops() {
    let rig = Rig::phone();
    // A thumb rests on the screen.
    rig.touch(0, Phase::Down, rig.elsewhere());
    ms(3_000);
    rig.touch(1, Phase::Down, rig.at(0.0, 0.0));
    ms(HOLD_MS);
    assert_eq!(rig.stops(), 0, "never shorter than the hold time");
    ms(DONE_MS - HOLD_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn stop_pressed_as_the_third_finger_stops() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.elsewhere());
    rig.touch(1, Phase::Down, LogicalPosition::new(200.0, 400.0));
    rig.touch(1, Phase::Move, LogicalPosition::new(260.0, 460.0));
    ms(500);
    rig.touch(2, Phase::Down, rig.at(0.0, 0.0));
    ms(DONE_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn the_resting_finger_lifting_does_not_touch_the_hold() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.elsewhere());
    rig.touch(1, Phase::Down, rig.at(0.0, 0.0));
    ms(600);
    rig.touch(0, Phase::Up, rig.elsewhere());
    ms(DONE_MS - 600);
    assert_eq!(rig.stops(), 1, "one second after Stop was pressed");
}

#[test]
fn lifting_the_stop_finger_early_cancels_whatever_else_is_down() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.elsewhere());
    rig.touch(1, Phase::Down, rig.at(0.0, 0.0));
    ms(HOLD_MS - 50);
    rig.touch(1, Phase::Up, rig.at(0.0, 0.0));
    ms(5_000);
    assert_eq!(rig.stops(), 0);
    // The resting finger does not turn into a press of anything.
    rig.touch(0, Phase::Move, rig.at(0.0, 0.0));
    ms(5_000);
    rig.touch(0, Phase::Up, rig.at(0.0, 0.0));
    assert_eq!(rig.stops(), 0);
}

#[test]
fn the_stop_finger_sliding_out_cancels_with_other_fingers_down() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.elsewhere());
    rig.touch(1, Phase::Down, rig.at(0.0, 0.0));
    ms(400);
    rig.touch(1, Phase::Move, rig.at(0.0, -4.0 * rig.height));
    ms(2_000);
    rig.touch(1, Phase::Move, rig.at(0.0, 0.0));
    ms(2_000);
    assert_eq!(rig.stops(), 0, "left: no hold until it is lifted");
    // Stop is not blocked by that finger: another one pressing it stops.
    rig.touch(2, Phase::Down, rig.at(0.0, 0.0));
    ms(DONE_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn a_finger_sliding_onto_stop_starts_no_hold_with_other_fingers_down() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.elsewhere());
    rig.touch(1, Phase::Down, LogicalPosition::new(200.0, 400.0));
    rig.touch(1, Phase::Move, rig.at(0.0, 0.0));
    ms(5_000);
    assert_eq!(rig.stops(), 0);
}

#[test]
fn two_fingers_on_stop_hold_it_and_the_second_takes_over() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.at(-10.0, 0.0));
    ms(400);
    rig.touch(1, Phase::Down, rig.at(10.0, 0.0));
    ms(DONE_MS - 400);
    assert_eq!(rig.stops(), 1, "the second finger did not restart the hold");
    rig.touch(0, Phase::Up, rig.at(-10.0, 0.0));
    rig.touch(1, Phase::Up, rig.at(10.0, 0.0));
    ms(1_000);
    // The first one lifts early: the second one holds on, from zero.
    rig.touch(0, Phase::Down, rig.at(-10.0, 0.0));
    rig.touch(1, Phase::Down, rig.at(10.0, 0.0));
    ms(600);
    rig.touch(0, Phase::Up, rig.at(-10.0, 0.0));
    ms(HOLD_MS);
    assert_eq!(
        rig.stops(),
        1,
        "a new press: never shorter than the hold time"
    );
    ms(DONE_MS - HOLD_MS);
    assert_eq!(rig.stops(), 2);
}

#[test]
fn a_cancelled_touch_stops_nothing() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.at(0.0, 0.0));
    rig.touch(1, Phase::Down, rig.at(10.0, 0.0));
    rig.touch(2, Phase::Down, rig.elsewhere());
    ms(900);
    // The system takes the touch away (a system gesture, a call): every finger is cancelled.
    rig.touch(0, Phase::Cancel, rig.at(0.0, 0.0));
    rig.touch(1, Phase::Cancel, rig.at(10.0, 0.0));
    rig.touch(2, Phase::Cancel, rig.elsewhere());
    ms(5_000);
    assert_eq!(rig.stops(), 0);
    rig.touch(0, Phase::Down, rig.at(0.0, 0.0));
    ms(HOLD_MS);
    assert_eq!(rig.stops(), 0, "from zero");
    ms(DONE_MS - HOLD_MS);
    assert_eq!(rig.stops(), 1);
}

#[test]
fn short_presses_with_a_resting_finger_do_not_add_up() {
    let rig = Rig::phone();
    rig.touch(0, Phase::Down, rig.elsewhere());
    for _ in 0..20 {
        rig.touch(1, Phase::Down, rig.at(0.0, 0.0));
        ms(400);
        rig.touch(1, Phase::Up, rig.at(0.0, 0.0));
        ms(30);
    }
    assert_eq!(rig.stops(), 0);
}

#[test]
fn the_mouse_and_the_keyboard_are_not_filtered() {
    // Desktop: no filter is installed there. The button telling its place changes nothing.
    let rig = Rig::new(1280.0, 800.0);
    assert!(rig.area.get().is_some());
    rig.press(rig.at(0.0, 0.0));
    ms(DONE_MS);
    assert_eq!(rig.stops(), 1);
}
