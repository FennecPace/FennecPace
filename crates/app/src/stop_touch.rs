//! Stop on a touch screen with more than one finger on it (safety rule: Stop is always on
//! screen and acts after a 1 s hold; a second finger must not take that away).
//!
//! The UI toolkit follows one finger. A second finger on the screen makes it release the
//! first, and a finger that comes down while another one is on the screen presses nothing.
//! A runner who holds Stop while the palm or the other hand touches the phone would get no
//! Stop, and neither would one who presses Stop while a thumb rests on the screen.
//!
//! [`StopTouchFilter`] sits between the touch screen and the toolkit and gives the Stop button
//! a clean single finger. It only chooses which fingers the toolkit hears of; the hold itself
//! (its second, its slack, what cancels it) stays where it was, in the button.
//!
//! - A finger that comes down on the Stop button owns the screen until it is lifted: every
//!   other finger that was down is taken away from the toolkit (cancelled), and every other
//!   finger that comes, moves or goes meanwhile is kept from it. The toolkit sees one finger
//!   press Stop, move and lift, whatever the others do.
//! - Only coming down on the button counts. A finger that slides onto it owns nothing, as a
//!   single finger that slides onto it starts no hold.
//! - An owner that left the button and its slack holds nothing any more (the button says so
//!   too, until it is lifted). The next finger that is on the button, having come down on it,
//!   takes over. The same when the owner is lifted while such a finger waits: Stop never
//!   depends on which of two fingers on it came first.
//! - With one finger on the screen, and whenever the place of the button is not known, the
//!   filter changes nothing: what comes in goes out.
//!
//! No toolkit and no platform code here: positions are logical window pixels, as the toolkit
//! counts them. The Android app feeds it (`crates/app-android`); desktops do not use it.

/// What a finger did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Came down.
    Down,
    /// Moved while down.
    Move,
    /// Was lifted.
    Up,
    /// The system took the touch away.
    Cancel,
}

/// One event of one finger.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Touch {
    /// The system's id of the finger: distinct among the fingers that are down, used again
    /// once a finger is lifted.
    pub id: i32,
    /// From the left edge of the window.
    pub x: f32,
    /// From the top edge of the window.
    pub y: f32,
    /// What the finger did.
    pub phase: Phase,
}

/// Where the Stop button is, in the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StopArea {
    /// Left edge, from the left edge of the window.
    pub x: f32,
    /// Top edge, from the top edge of the window.
    pub y: f32,
    /// Width of the button.
    pub width: f32,
    /// Height of the button.
    pub height: f32,
    /// How far outside the button a finger that holds it may stray.
    pub slack: f32,
}

impl StopArea {
    /// The area, if it is one: a button without a size, or with a place that is no number,
    /// is not on screen.
    fn usable(self) -> Option<Self> {
        let finite = [self.x, self.y, self.width, self.height, self.slack]
            .iter()
            .all(|value| value.is_finite());
        (finite && self.width > 0.0 && self.height > 0.0 && self.slack >= 0.0).then_some(self)
    }

    /// On the button, as the toolkit decides which control a press belongs to.
    fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    /// On the button or within its slack, as the button decides whether a hold goes on.
    fn holds(self, x: f32, y: f32) -> bool {
        x >= self.x - self.slack
            && x <= self.x + self.width + self.slack
            && y >= self.y - self.slack
            && y <= self.y + self.height + self.slack
    }
}

#[derive(Debug, Clone, Copy)]
struct Finger {
    id: i32,
    x: f32,
    y: f32,
    /// The toolkit knows this finger: its events are passed on.
    passed: bool,
    /// It came down on the Stop button and has not left the button and its slack since.
    on_stop: bool,
}

/// See the module.
#[derive(Debug, Default)]
pub struct StopTouchFilter {
    area: Option<StopArea>,
    /// The fingers that are down, in the order they came.
    fingers: Vec<Finger>,
    /// The finger that came down on Stop and has the screen to itself until it is lifted.
    owner: Option<i32>,
}

impl StopTouchFilter {
    /// Tells where the Stop button is now; `None`, or an area without a size, when there is
    /// none to press. Call it whenever the button moves, changes size, appears or goes.
    ///
    /// A finger that holds the button stays its owner. One that the new place leaves outside
    /// the button and its slack holds nothing any more, as after moving there.
    pub fn set_area(&mut self, area: Option<StopArea>) {
        self.area = area.and_then(StopArea::usable);
        if let Some(area) = self.area {
            for finger in &mut self.fingers {
                finger.on_stop &= area.holds(finger.x, finger.y);
            }
        }
    }

    /// Takes one event from the touch screen and returns what the toolkit gets instead, in
    /// order: nothing, the event itself, or the event with cancels of other fingers before it.
    pub fn feed(&mut self, touch: Touch) -> Vec<Touch> {
        let mut out = Vec::new();
        match touch.phase {
            Phase::Down => self.down(touch, &mut out),
            Phase::Move => self.moved(touch, &mut out),
            Phase::Up | Phase::Cancel => self.lifted(touch, &mut out),
        }
        out
    }

    fn position(&self, id: i32) -> Option<usize> {
        self.fingers.iter().position(|finger| finger.id == id)
    }

    /// The owner, while it still holds the button.
    fn holding_owner(&self) -> bool {
        self.owner
            .and_then(|id| self.position(id))
            .and_then(|index| self.fingers.get(index))
            .is_some_and(|finger| finger.on_stop)
    }

    fn down(&mut self, touch: Touch, out: &mut Vec<Touch>) {
        // An id that is still down: its lift was never told. That finger is gone.
        if let Some(index) = self.position(touch.id) {
            let stale = self.fingers.remove(index);
            if self.owner == Some(stale.id) {
                self.owner = None;
            }
            if stale.passed {
                out.push(Touch {
                    id: stale.id,
                    x: stale.x,
                    y: stale.y,
                    phase: Phase::Cancel,
                });
            }
        }
        let on_stop = self
            .area
            .is_some_and(|area| area.contains(touch.x, touch.y));
        // While a finger owns the screen, the toolkit hears of no other.
        let passed = self.owner.is_none() && !on_stop;
        self.fingers.push(Finger {
            id: touch.id,
            x: touch.x,
            y: touch.y,
            passed,
            on_stop,
        });
        if passed {
            out.push(touch);
        } else {
            self.hand_over(out);
        }
    }

    fn moved(&mut self, touch: Touch, out: &mut Vec<Touch>) {
        let Some(index) = self.position(touch.id) else {
            // A finger never seen coming down: not ours to judge.
            out.push(touch);
            return;
        };
        let area = self.area;
        let Some(finger) = self.fingers.get_mut(index) else {
            return;
        };
        finger.x = touch.x;
        finger.y = touch.y;
        if let Some(area) = area {
            finger.on_stop &= area.holds(touch.x, touch.y);
        }
        if finger.passed {
            out.push(touch);
        }
        self.hand_over(out);
    }

    fn lifted(&mut self, touch: Touch, out: &mut Vec<Touch>) {
        let Some(index) = self.position(touch.id) else {
            out.push(touch);
            return;
        };
        let finger = self.fingers.remove(index);
        if self.owner == Some(finger.id) {
            self.owner = None;
        }
        if finger.passed {
            out.push(touch);
        }
        // A cancel takes every finger away, one after the other: none of them takes over.
        if touch.phase == Phase::Up {
            self.hand_over(out);
        }
    }

    /// Gives the screen to a finger that is on the Stop button, having come down on it, unless
    /// the owner still holds the button. Every finger the toolkit knows is taken away from it
    /// first, so that it sees this one come down alone.
    fn hand_over(&mut self, out: &mut Vec<Touch>) {
        if self.holding_owner() {
            return;
        }
        let Some(area) = self.area else {
            return;
        };
        let Some(heir) = self.fingers.iter().position(|finger| {
            !finger.passed && finger.on_stop && area.contains(finger.x, finger.y)
        }) else {
            return;
        };
        for finger in &mut self.fingers {
            if finger.passed {
                finger.passed = false;
                out.push(Touch {
                    id: finger.id,
                    x: finger.x,
                    y: finger.y,
                    phase: Phase::Cancel,
                });
            }
        }
        if let Some(finger) = self.fingers.get_mut(heir) {
            finger.passed = true;
            self.owner = Some(finger.id);
            out.push(Touch {
                id: finger.id,
                x: finger.x,
                y: finger.y,
                phase: Phase::Down,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Stop button of 100 by 60 at (200, 800), with 32 of slack.
    const AREA: StopArea = StopArea {
        x: 200.0,
        y: 800.0,
        width: 100.0,
        height: 60.0,
        slack: 32.0,
    };
    /// On the button.
    const STOP: (f32, f32) = (250.0, 830.0);
    /// Far from it.
    const ELSEWHERE: (f32, f32) = (50.0, 300.0);

    fn filter() -> StopTouchFilter {
        let mut filter = StopTouchFilter::default();
        filter.set_area(Some(AREA));
        filter
    }

    fn touch(id: i32, phase: Phase, (x, y): (f32, f32)) -> Touch {
        Touch { id, x, y, phase }
    }

    fn down(id: i32, at: (f32, f32)) -> Touch {
        touch(id, Phase::Down, at)
    }

    fn moved(id: i32, at: (f32, f32)) -> Touch {
        touch(id, Phase::Move, at)
    }

    fn up(id: i32, at: (f32, f32)) -> Touch {
        touch(id, Phase::Up, at)
    }

    fn cancel(id: i32, at: (f32, f32)) -> Touch {
        touch(id, Phase::Cancel, at)
    }

    /// What the toolkit makes of the events it gets, reduced to what the Stop button sees:
    /// whether a single finger is pressed on it. It follows the toolkit's rule: the first
    /// finger presses, a second one releases it, and a finger left over after two presses
    /// again where it is.
    #[derive(Default)]
    struct Toolkit {
        down: Vec<(i32, f32, f32)>,
        /// The finger that presses, and whether it pressed the Stop button.
        pressed: Option<(i32, bool)>,
        /// Presses of the Stop button so far.
        stop_presses: u32,
    }

    impl Toolkit {
        fn take(&mut self, events: &[Touch]) {
            for event in events {
                match event.phase {
                    Phase::Down => {
                        self.down.retain(|finger| finger.0 != event.id);
                        self.down.push((event.id, event.x, event.y));
                        match self.down.len() {
                            1 => self.press(event.id, event.x, event.y),
                            2 => self.pressed = None,
                            _ => {}
                        }
                    }
                    Phase::Move => {
                        if let Some(finger) = self.down.iter_mut().find(|f| f.0 == event.id) {
                            finger.1 = event.x;
                            finger.2 = event.y;
                        }
                    }
                    Phase::Up | Phase::Cancel => {
                        let before = self.down.len();
                        self.down.retain(|finger| finger.0 != event.id);
                        if self.pressed.is_some_and(|(id, _)| id == event.id) {
                            self.pressed = None;
                        }
                        if before == 2
                            && self.down.len() == 1
                            && event.phase == Phase::Up
                            && let Some(&(id, x, y)) = self.down.first()
                        {
                            self.press(id, x, y);
                        }
                    }
                }
            }
        }

        fn press(&mut self, id: i32, x: f32, y: f32) {
            let on_stop = AREA.contains(x, y);
            self.pressed = Some((id, on_stop));
            if on_stop {
                self.stop_presses += 1;
            }
        }

        fn stop_pressed(&self) -> bool {
            self.pressed.is_some_and(|(_, on_stop)| on_stop)
        }
    }

    /// A filter and the toolkit behind it.
    struct Screen {
        filter: StopTouchFilter,
        toolkit: Toolkit,
    }

    impl Screen {
        fn new() -> Self {
            Self {
                filter: filter(),
                toolkit: Toolkit::default(),
            }
        }

        fn feed(&mut self, touch: Touch) -> Vec<Touch> {
            let out = self.filter.feed(touch);
            self.toolkit.take(&out);
            out
        }

        fn stop_pressed(&self) -> bool {
            self.toolkit.stop_pressed()
        }
    }

    #[test]
    fn one_finger_goes_through_unchanged() {
        let mut filter = filter();
        for event in [
            down(0, STOP),
            moved(0, (255.0, 835.0)),
            moved(0, ELSEWHERE),
            moved(0, STOP),
            up(0, STOP),
            down(0, ELSEWHERE),
            moved(0, STOP),
            up(0, STOP),
            down(3, STOP),
            cancel(3, STOP),
        ] {
            assert_eq!(filter.feed(event), vec![event]);
        }
    }

    #[test]
    fn the_toolkit_alone_loses_the_hold_to_a_second_finger() {
        // The defect, in the stand-in for the toolkit: this is what the filter is for.
        let mut toolkit = Toolkit::default();
        toolkit.take(&[down(0, STOP)]);
        assert!(toolkit.stop_pressed());
        toolkit.take(&[down(1, ELSEWHERE)]);
        assert!(!toolkit.stop_pressed());
        // And Stop as the second finger presses nothing.
        let mut toolkit = Toolkit::default();
        toolkit.take(&[down(0, ELSEWHERE), down(1, STOP)]);
        assert!(!toolkit.stop_pressed());
        assert_eq!(toolkit.stop_presses, 0);
    }

    #[test]
    fn a_second_finger_elsewhere_does_not_reach_the_toolkit_during_the_hold() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        assert!(screen.feed(down(1, ELSEWHERE)).is_empty());
        assert!(screen.feed(moved(1, (60.0, 310.0))).is_empty());
        assert!(screen.stop_pressed());
        // The holding finger is still heard.
        assert_eq!(
            screen.feed(moved(0, (251.0, 831.0))),
            vec![moved(0, (251.0, 831.0))]
        );
        assert!(screen.feed(up(1, (60.0, 310.0))).is_empty());
        // More fingers, coming and going.
        for id in 2..8 {
            assert!(screen.feed(down(id, ELSEWHERE)).is_empty());
        }
        for id in 2..8 {
            assert!(screen.feed(up(id, ELSEWHERE)).is_empty());
        }
        assert!(screen.stop_pressed());
        assert_eq!(screen.toolkit.stop_presses, 1, "one press, never renewed");
        assert_eq!(screen.feed(up(0, STOP)), vec![up(0, STOP)]);
        assert!(!screen.stop_pressed());
    }

    #[test]
    fn stop_pressed_as_the_second_finger_is_a_clean_press() {
        let mut screen = Screen::new();
        screen.feed(down(0, ELSEWHERE));
        screen.feed(moved(0, (55.0, 305.0)));
        // The resting finger is taken away where it is, then Stop is pressed.
        assert_eq!(
            screen.feed(down(1, STOP)),
            vec![cancel(0, (55.0, 305.0)), down(1, STOP)]
        );
        assert!(screen.stop_pressed());
        // The resting finger is not heard again, not when it moves and not when it lifts.
        assert!(screen.feed(moved(0, (70.0, 320.0))).is_empty());
        assert!(screen.feed(up(0, (70.0, 320.0))).is_empty());
        assert!(screen.stop_pressed());
        assert_eq!(screen.toolkit.stop_presses, 1);
    }

    #[test]
    fn stop_pressed_as_the_third_finger_is_a_clean_press() {
        let mut screen = Screen::new();
        screen.feed(down(0, ELSEWHERE));
        screen.feed(down(1, (300.0, 100.0)));
        assert_eq!(
            screen.feed(down(2, STOP)),
            vec![
                cancel(0, ELSEWHERE),
                cancel(1, (300.0, 100.0)),
                down(2, STOP)
            ]
        );
        assert!(screen.stop_pressed());
    }

    #[test]
    fn the_first_finger_lifting_does_not_touch_the_hold_of_the_second() {
        let mut screen = Screen::new();
        screen.feed(down(0, ELSEWHERE));
        screen.feed(down(1, STOP));
        assert!(screen.feed(up(0, ELSEWHERE)).is_empty());
        assert!(screen.stop_pressed());
        assert_eq!(screen.toolkit.stop_presses, 1);
        // Its id comes back with a new finger: still not heard.
        assert!(screen.feed(down(0, ELSEWHERE)).is_empty());
        assert!(screen.stop_pressed());
        assert_eq!(screen.feed(up(1, STOP)), vec![up(1, STOP)]);
        // The finger kept away stays away until it is lifted; the next one is heard.
        assert!(screen.feed(moved(0, ELSEWHERE)).is_empty());
        assert!(screen.feed(up(0, ELSEWHERE)).is_empty());
        assert_eq!(screen.feed(down(0, ELSEWHERE)), vec![down(0, ELSEWHERE)]);
    }

    #[test]
    fn a_finger_that_slides_out_is_passed_on_and_keeps_the_screen() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        // The toolkit hears the way out: the button cancels the hold by its own rule.
        assert_eq!(screen.feed(moved(0, ELSEWHERE)), vec![moved(0, ELSEWHERE)]);
        // A finger elsewhere is still kept away: no press of anything else by accident.
        assert!(screen.feed(down(1, (300.0, 100.0))).is_empty());
        assert_eq!(screen.feed(up(0, ELSEWHERE)), vec![up(0, ELSEWHERE)]);
    }

    #[test]
    fn a_finger_that_slides_onto_stop_owns_nothing() {
        let mut screen = Screen::new();
        screen.feed(down(0, ELSEWHERE));
        assert_eq!(screen.feed(moved(0, STOP)), vec![moved(0, STOP)]);
        // So a second finger is heard as ever: the toolkit releases the first.
        assert_eq!(
            screen.feed(down(1, (300.0, 100.0))),
            vec![down(1, (300.0, 100.0))]
        );
        assert_eq!(screen.toolkit.stop_presses, 0);
    }

    #[test]
    fn stop_can_be_pressed_while_a_finger_that_left_it_is_still_down() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        screen.feed(moved(0, ELSEWHERE));
        // The finger that left is taken away, the new one presses.
        assert_eq!(
            screen.feed(down(1, STOP)),
            vec![cancel(0, ELSEWHERE), down(1, STOP)]
        );
        assert!(screen.stop_pressed());
        // Coming back does not give the first finger anything.
        assert!(screen.feed(moved(0, STOP)).is_empty());
        assert!(screen.feed(up(0, STOP)).is_empty());
        assert!(screen.stop_pressed());
    }

    #[test]
    fn within_the_slack_the_owner_keeps_stop() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        // 20 above the button: within the slack of 32.
        screen.feed(moved(0, (250.0, 780.0)));
        assert!(screen.feed(down(1, STOP)).is_empty());
        assert_eq!(screen.toolkit.stop_presses, 1, "the hold is not renewed");
    }

    #[test]
    fn a_second_finger_on_stop_changes_nothing_and_takes_over_when_the_first_lifts() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        assert!(screen.feed(down(1, (260.0, 840.0))).is_empty());
        assert_eq!(screen.toolkit.stop_presses, 1);
        // The first one lifts: the toolkit sees it go and the other one press.
        assert_eq!(
            screen.feed(up(0, STOP)),
            vec![up(0, STOP), down(1, (260.0, 840.0))]
        );
        assert!(screen.stop_pressed());
        assert_eq!(
            screen.toolkit.stop_presses, 2,
            "a new press: a new full hold"
        );
    }

    #[test]
    fn a_second_finger_on_stop_takes_over_when_the_first_slides_out() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        screen.feed(down(1, (260.0, 840.0)));
        assert_eq!(
            screen.feed(moved(0, ELSEWHERE)),
            vec![
                moved(0, ELSEWHERE),
                cancel(0, ELSEWHERE),
                down(1, (260.0, 840.0))
            ]
        );
        assert!(screen.stop_pressed());
    }

    #[test]
    fn a_waiting_finger_that_left_stop_does_not_take_over() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        screen.feed(down(1, (260.0, 840.0)));
        screen.feed(moved(1, ELSEWHERE));
        screen.feed(moved(1, (260.0, 840.0)));
        assert_eq!(screen.feed(up(0, STOP)), vec![up(0, STOP)]);
        assert!(!screen.stop_pressed());
    }

    #[test]
    fn a_pointer_id_used_again_is_a_new_finger() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        screen.feed(up(0, STOP));
        // The same id elsewhere owns nothing.
        screen.feed(down(0, ELSEWHERE));
        assert_eq!(
            screen.feed(down(1, (300.0, 100.0))),
            vec![down(1, (300.0, 100.0))]
        );
        screen.feed(up(1, (300.0, 100.0)));
        screen.feed(up(0, ELSEWHERE));
        // And the same id on Stop owns it again.
        screen.feed(down(0, STOP));
        assert!(screen.feed(down(1, ELSEWHERE)).is_empty());
        assert!(screen.stop_pressed());
    }

    #[test]
    fn a_down_for_an_id_that_never_lifted_replaces_that_finger() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        // The lift was lost. The old finger is taken away; the new one is judged afresh.
        assert_eq!(
            screen.feed(down(0, ELSEWHERE)),
            vec![cancel(0, STOP), down(0, ELSEWHERE)]
        );
        assert!(!screen.stop_pressed());
        assert_eq!(
            screen.feed(down(0, STOP)),
            vec![cancel(0, ELSEWHERE), down(0, STOP)]
        );
        assert!(screen.stop_pressed());
        assert!(screen.feed(down(1, ELSEWHERE)).is_empty());
    }

    #[test]
    fn a_cancel_ends_everything_and_nobody_takes_over() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        screen.feed(down(1, (260.0, 840.0)));
        screen.feed(down(2, ELSEWHERE));
        // The system cancels the gesture: one cancel per finger.
        assert_eq!(screen.feed(cancel(0, STOP)), vec![cancel(0, STOP)]);
        assert!(screen.feed(cancel(1, (260.0, 840.0))).is_empty());
        assert!(screen.feed(cancel(2, ELSEWHERE)).is_empty());
        assert!(!screen.stop_pressed());
        assert_eq!(screen.toolkit.stop_presses, 1);
        // Nothing is left over: the next finger is the first one again.
        assert_eq!(screen.feed(down(0, STOP)), vec![down(0, STOP)]);
        assert!(screen.stop_pressed());
    }

    #[test]
    fn the_button_moving_under_the_finger_keeps_the_owner() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        // The layout moves the button by 20: the finger is within its slack.
        screen.filter.set_area(Some(StopArea {
            y: AREA.y + 20.0,
            ..AREA
        }));
        assert!(screen.feed(down(1, ELSEWHERE)).is_empty());
        assert!(screen.stop_pressed());
    }

    #[test]
    fn the_button_moving_away_frees_stop_for_the_next_finger() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        // The screen turns: the button is somewhere else now.
        let turned = StopArea {
            x: 700.0,
            y: 300.0,
            ..AREA
        };
        screen.filter.set_area(Some(turned));
        // The old finger still owns the screen: others are kept away.
        assert!(screen.feed(down(1, ELSEWHERE)).is_empty());
        // But a finger on the button, where it is now, takes over.
        assert_eq!(
            screen.feed(down(2, (750.0, 330.0))),
            vec![cancel(0, STOP), down(2, (750.0, 330.0))]
        );
        assert!(screen.feed(down(3, STOP)).is_empty());
    }

    #[test]
    fn the_button_going_away_during_a_hold_leaves_the_owner_alone() {
        let mut screen = Screen::new();
        screen.feed(down(0, STOP));
        screen.filter.set_area(None);
        assert_eq!(
            screen.feed(moved(0, (251.0, 831.0))),
            vec![moved(0, (251.0, 831.0))]
        );
        assert!(screen.feed(down(1, ELSEWHERE)).is_empty());
        assert_eq!(screen.feed(up(0, STOP)), vec![up(0, STOP)]);
        assert!(screen.feed(up(1, ELSEWHERE)).is_empty());
        // From here on nothing is changed.
        for event in [
            down(0, STOP),
            down(1, ELSEWHERE),
            up(0, STOP),
            up(1, ELSEWHERE),
        ] {
            assert_eq!(screen.feed(event), vec![event]);
        }
    }

    #[test]
    fn without_a_usable_area_nothing_is_changed() {
        let unusable = [
            None,
            Some(StopArea { width: 0.0, ..AREA }),
            Some(StopArea {
                height: 0.0,
                ..AREA
            }),
            Some(StopArea {
                width: -5.0,
                ..AREA
            }),
            Some(StopArea {
                x: f32::NAN,
                ..AREA
            }),
            Some(StopArea {
                height: f32::INFINITY,
                ..AREA
            }),
            Some(StopArea {
                slack: -1.0,
                ..AREA
            }),
        ];
        for area in unusable {
            let mut filter = StopTouchFilter::default();
            filter.set_area(area);
            for event in [
                down(0, STOP),
                down(1, ELSEWHERE),
                moved(0, (251.0, 831.0)),
                down(2, STOP),
                up(1, ELSEWHERE),
                moved(2, ELSEWHERE),
                cancel(0, STOP),
                cancel(2, ELSEWHERE),
                // Events of fingers never seen coming down, too.
                moved(7, STOP),
                up(7, STOP),
            ] {
                assert_eq!(filter.feed(event), vec![event], "area {area:?}");
            }
        }
    }

    #[test]
    fn the_edges_of_the_button_follow_the_toolkit() {
        // Left and top edge belong to the button, right and bottom edge do not.
        for (at, on) in [
            ((200.0, 800.0), true),
            ((299.9, 859.9), true),
            ((300.0, 830.0), false),
            ((250.0, 860.0), false),
            ((199.9, 830.0), false),
        ] {
            let mut screen = Screen::new();
            screen.feed(down(0, ELSEWHERE));
            let out = screen.feed(down(1, at));
            assert_eq!(out.len(), if on { 2 } else { 1 }, "at {at:?}");
            assert_eq!(screen.stop_pressed(), on, "at {at:?}");
        }
    }

    /// Every order of events three fingers can produce in six steps, on and off the button:
    /// the toolkit never has two fingers while one of them presses Stop, the press of a
    /// finger that came down on Stop is never lost to another finger, and the filter forgets
    /// every finger that is lifted.
    #[test]
    fn no_order_of_events_takes_a_held_stop_away() {
        const PLACES: [(f32, f32); 2] = [STOP, ELSEWHERE];
        // One step: finger, action (0 down, 1 move, 2 up), place.
        let steps: Vec<(i32, u8, (f32, f32))> = (0..3)
            .flat_map(|id| (0..3).flat_map(move |action| PLACES.map(|place| (id, action, place))))
            .collect();
        let mut sequence = vec![0usize; 6];
        let mut checked = 0u32;
        loop {
            let mut screen = Screen::new();
            let mut is_down = [false; 3];
            let mut valid = true;
            for &step in &sequence {
                let Some(&(id, action, place)) = steps.get(step) else {
                    continue;
                };
                let Some(finger_down) = usize::try_from(id).ok().and_then(|i| is_down.get_mut(i))
                else {
                    continue;
                };
                // Only what a touch screen can report: down when up, move and up when down.
                if (action == 0) == *finger_down {
                    valid = false;
                    break;
                }
                // A press by the finger that came down on Stop. (The toolkit also presses
                // with a finger that slid onto Stop when another one lifts; that press was
                // never one of a single finger either, and it is not kept.)
                let holder = screen.toolkit.pressed.map(|(holder, _)| holder);
                let held_before = screen.stop_pressed() && screen.filter.owner == holder;
                let phase = match action {
                    0 => Phase::Down,
                    1 => Phase::Move,
                    _ => Phase::Up,
                };
                *finger_down = action != 2;
                screen.feed(touch(id, phase, place));
                assert!(
                    !(screen.stop_pressed() && screen.toolkit.down.len() > 1),
                    "two fingers in the toolkit during a press of Stop: {sequence:?}"
                );
                if held_before && holder != Some(id) {
                    assert!(
                        screen.stop_pressed(),
                        "another finger ended a press of Stop: {sequence:?}"
                    );
                }
            }
            if valid {
                checked += 1;
                let down_now = is_down.iter().filter(|down| **down).count();
                assert_eq!(screen.filter.fingers.len(), down_now, "{sequence:?}");
                if down_now == 0 {
                    assert_eq!(screen.filter.owner, None);
                    assert!(screen.toolkit.down.is_empty(), "{sequence:?}");
                }
            }
            // Next sequence.
            let mut place = 0;
            loop {
                let Some(digit) = sequence.get_mut(place) else {
                    assert!(checked > 10_000, "only {checked} sequences were possible");
                    return;
                };
                *digit += 1;
                if *digit < steps.len() {
                    break;
                }
                *digit = 0;
                place += 1;
            }
        }
    }
}
