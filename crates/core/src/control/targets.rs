//! Turning a requested speed or incline into the values that are written, one at a time.
//!
//! For every request, in this order:
//!
//! 1. **Clamp** to the machine range and the user caps, and **snap** down to the machine
//!    increment. Both happen in [`SpeedBounds::resolve`] / [`InclineBounds::resolve`] (safety
//!    rule 2: in the core, never in the UI); the result says what was asked, what will be sent
//!    and why they differ.
//! 2. **Coalesce**: a plan holds one goal. A newer request replaces it, so rapid taps do not
//!    queue up. The first write of a fresh plan waits for the settle time
//!    ([`TargetConfig::settle`]) so a burst of taps becomes one write.
//! 3. **Ramp** (speed only, safety rule 6: ramp, never jump): [`ramp_step`] moves at most one
//!    step towards the goal per write, and after the machine accepted a write the next one
//!    waits for [`RampConfig::interval`].
//!
//! A plan never loops over time: [`SpeedPlan::next`] yields at most one write however much time
//! has passed, so a huge time step cannot produce a burst.
//!
//! Incline is not ramped: the deck motor is slow by itself and rule 6 is about belt speed.
//!
//! Nothing here writes. The controller in [`crate::control::belt`] takes the value from a plan
//! through the gate in [`crate::safety::link`] to the FTMS session.

use std::num::NonZeroU16;
use std::time::Duration;

use crate::safety::caps::{BoundedIncline, BoundedSpeed, InclineBounds, SpeedBounds};
use crate::units::{Incline, Speed};

/// The user's ramp rate setting: how fast the app moves the speed target, in 0.01 km/h per
/// second (safety rule 6: "the ramp rate is a setting with a safe default").
///
/// Always within [`RampRate::MIN`] and [`RampRate::MAX`]: a value outside is clamped when the
/// rate is made, here in the core and not in the UI, so no settings file and no caller can
/// produce a faster ramp than the fastest allowed one.
// The limits and the default are choices, not measurements: the app has been tried on very few
// treadmills.
// The machine's own acceleration limit applies on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RampRate(u16);

impl RampRate {
    /// The slowest rate: 0.10 km/h per second. One write per second still moves the target by
    /// at least one 0.01 km/h step of FTMS, and by at least the machine increment (see
    /// [`ramp_step`]), so every ramp reaches its goal.
    pub const MIN: Self = Self(10);
    /// The fastest rate: 3.00 km/h per second.
    pub const MAX: Self = Self(300);
    /// The rate of a fresh installation: 1.00 km/h per second.
    ///
    /// This is the default of the user setting. [`RampConfig::default`], which a controller
    /// built without a setting uses, is slower.
    pub const DEFAULT: Self = Self(100);

    /// A rate of `value` 0.01 km/h per second, clamped to [`Self::MIN`]..=[`Self::MAX`]. Zero
    /// becomes the minimum: a ramp never stands still.
    #[must_use]
    pub const fn from_centi_kmh_per_s(value: u16) -> Self {
        if value < Self::MIN.0 {
            Self::MIN
        } else if value > Self::MAX.0 {
            Self::MAX
        } else {
            Self(value)
        }
    }

    /// As [`Self::from_centi_kmh_per_s`], for a signed value such as a UI integer. A negative
    /// value becomes the minimum, one above `u16::MAX` the maximum.
    #[must_use]
    pub fn saturating_from_i32(value: i32) -> Self {
        let clamped = value.clamp(i32::from(Self::MIN.0), i32::from(Self::MAX.0));
        // In range after the clamp, so the conversion cannot fail.
        u16::try_from(clamped).map_or(Self::MIN, Self)
    }

    /// The rate in 0.01 km/h per second.
    #[must_use]
    pub const fn centi_kmh_per_s(self) -> u16 {
        self.0
    }
}

impl Default for RampRate {
    /// [`RampRate::DEFAULT`].
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// How fast the app moves the speed target (safety rule 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RampConfig {
    /// Largest change of the speed target in one write, in 0.01 km/h. If the machine increment
    /// is larger, one increment is used: it is the smallest change the machine can make.
    pub step: NonZeroU16,
    /// Shortest time between the machine accepting one speed write and the next being sent.
    /// Zero removes the pause; the step still limits every single write.
    pub interval: Duration,
}

impl Default for RampConfig {
    /// 0.50 km/h per second.
    ///
    /// Chosen to be gentle, not measured: going from a 6:35 /km recovery to a 3:35 /km repeat
    /// (9.1 to 16.7 km/h) takes 16 s. The app has been tried on very
    /// few treadmills, so this errs on the slow side; the machine's own acceleration limit
    /// applies on top.
    fn default() -> Self {
        Self {
            step: DEFAULT_STEP,
            interval: Duration::from_secs(1),
        }
    }
}

const DEFAULT_STEP: NonZeroU16 = match NonZeroU16::new(50) {
    Some(step) => step,
    None => NonZeroU16::MIN,
};

impl RampConfig {
    /// The ramp for a [`RampRate`]: one write per second, each changing the target by what the
    /// rate allows in one second.
    #[must_use]
    pub const fn from_rate(rate: RampRate) -> Self {
        Self {
            step: match NonZeroU16::new(rate.centi_kmh_per_s()) {
                Some(step) => step,
                // Not reachable: a rate is at least `RampRate::MIN`.
                None => NonZeroU16::MIN,
            },
            interval: Duration::from_secs(1),
        }
    }
}

/// How long a fresh request waits before its first write by default. See
/// [`TargetConfig::settle`].
pub const DEFAULT_SETTLE: Duration = Duration::from_millis(200);

/// Timing of target writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TargetConfig {
    /// The speed ramp.
    pub ramp: RampConfig,
    /// How long a fresh request waits before its first write, so that rapid taps become one
    /// write. Counted from the first tap, not restarted by later ones, so the delay is bounded.
    pub settle: Duration,
}

impl Default for TargetConfig {
    /// The default ramp and a settle time of 200 ms.
    fn default() -> Self {
        Self {
            ramp: RampConfig::default(),
            settle: DEFAULT_SETTLE,
        }
    }
}

/// The next speed to write on the way from `from` to `goal`: at most `step` away from `from`
/// (or one machine increment, if that is larger), and always a writable value.
///
/// `from` is the speed the machine is at or was last told, in 0.01 km/h. It need not be
/// writable itself: it may lie off the increment grid (a measured speed), below the machine
/// minimum (a belt that is starting) or above the user cap (set on the console). In those cases
/// the result is the writable value nearest to one step from `from`, so:
///
/// - the result never lies past the cap or the machine range, even if that makes the change
///   larger than one step (rule 2 outranks rule 6; this only ever happens downwards from above
///   the cap, or upwards from below the machine minimum to the minimum);
/// - otherwise the result differs from `from` by no more than the step.
///
/// Returns `goal` itself once it is within one step.
#[must_use]
pub fn ramp_step(
    bounds: &SpeedBounds,
    from: u16,
    goal: BoundedSpeed,
    step: NonZeroU16,
) -> BoundedSpeed {
    let step = step.get().max(bounds.limits().increment().get());
    // Re-bound the goal: it may come from other bounds than these.
    let goal = bounds.at_or_below(goal.centi_kmh());
    let goal_value = goal.centi_kmh();
    if from < goal_value {
        // Snapping down keeps the change within one step; the goal is on the grid, so the
        // result never passes it.
        bounds.at_or_below(from.saturating_add(step).min(goal_value))
    } else if from > goal_value {
        // Snapping up, for the same reason in the other direction.
        bounds.at_or_above(from.saturating_sub(step).max(goal_value))
    } else {
        goal
    }
}

/// What a plan wants done now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Next<T> {
    /// No goal.
    Idle,
    /// A goal exists but it is not time to write: settling, ramp pause, or no speed reported
    /// by the machine yet to ramp from.
    Wait,
    /// The machine's known target already equals the goal. Nothing to write; the plan is done.
    Reached,
    /// Write this value.
    Write(T),
}

/// The app's one pending speed goal and the timing of its ramp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeedPlan {
    config: TargetConfig,
    goal: Option<Speed>,
    settle: Duration,
    pause: Duration,
}

impl SpeedPlan {
    /// A plan without a goal.
    #[must_use]
    pub const fn new(config: TargetConfig) -> Self {
        Self {
            config,
            goal: None,
            settle: Duration::ZERO,
            pause: Duration::ZERO,
        }
    }

    /// The requested speed being pursued, as asked (not yet clamped).
    #[must_use]
    pub const fn goal(&self) -> Option<Speed> {
        self.goal
    }

    /// The ramp in force.
    #[must_use]
    pub const fn ramp(&self) -> RampConfig {
        self.config.ramp
    }

    /// Replaces the ramp, for the next write on. The goal stays. A ramp under way carries on
    /// from the target the machine holds, one step of the new size at a time: nothing is
    /// written because of the change, and no write is brought forward. A ramp pause already
    /// running is cut to the new interval if that is shorter, so a slower ramp made faster
    /// does not wait out the old pause.
    pub fn set_ramp(&mut self, ramp: RampConfig) {
        self.config.ramp = ramp;
        self.pause = self.pause.min(ramp.interval);
    }

    /// Sets the goal, replacing any earlier one (coalescing). A fresh plan starts its settle
    /// time; a plan already under way keeps its timing.
    pub const fn request(&mut self, requested: Speed) {
        if self.goal.is_none() {
            self.settle = self.config.settle;
        }
        self.goal = Some(requested);
    }

    /// Sets the goal without settle time, for ramps the app starts itself (stopping).
    pub const fn request_now(&mut self, requested: Speed) {
        self.goal = Some(requested);
        self.settle = Duration::ZERO;
    }

    /// Drops the goal. The ramp pause keeps running, so a new request right after cannot write
    /// sooner than the ramp allows.
    pub const fn cancel(&mut self) {
        self.goal = None;
        self.settle = Duration::ZERO;
    }

    /// Time passed. Any span is fine, including zero and `Duration::MAX`.
    pub const fn elapsed(&mut self, span: Duration) {
        self.settle = self.settle.saturating_sub(span);
        self.pause = self.pause.saturating_sub(span);
    }

    /// The machine accepted a speed write, or did not answer it: start the ramp pause.
    pub const fn accepted(&mut self) {
        self.pause = self.config.ramp.interval;
    }

    /// What to do now. `known_target` is the speed target the machine accepted or announced
    /// last; `measured` is the belt speed it reports. The ramp starts from the known target, or
    /// from the measured speed if no target is known.
    #[must_use]
    pub fn next(
        &self,
        bounds: &SpeedBounds,
        known_target: Option<Speed>,
        measured: Option<Speed>,
    ) -> Next<BoundedSpeed> {
        let Some(goal) = self.goal else {
            return Next::Idle;
        };
        if !self.settle.is_zero() || !self.pause.is_zero() {
            return Next::Wait;
        }
        let goal = bounds.resolve(goal).target;
        if known_target == Some(goal.speed()) {
            return Next::Reached;
        }
        match known_target.or(measured) {
            Some(from) => Next::Write(ramp_step(
                bounds,
                from.centi_kmh(),
                goal,
                self.config.ramp.step,
            )),
            None => Next::Wait,
        }
    }
}

/// How long an incline target that failed on the way or was not answered waits before it is
/// written again.
// A choice, not a measurement: as long as a step of the default speed ramp.
pub const INCLINE_RETRY_PAUSE: Duration = Duration::from_secs(1);

/// The app's one pending incline goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InclinePlan {
    settle_time: Duration,
    goal: Option<Incline>,
    settle: Duration,
}

impl InclinePlan {
    /// A plan without a goal.
    #[must_use]
    pub const fn new(config: TargetConfig) -> Self {
        Self {
            settle_time: config.settle,
            goal: None,
            settle: Duration::ZERO,
        }
    }

    /// The requested incline being pursued, as asked (not yet clamped).
    #[must_use]
    pub const fn goal(&self) -> Option<Incline> {
        self.goal
    }

    /// Sets the goal, replacing any earlier one (coalescing). A fresh plan starts its settle
    /// time.
    pub const fn request(&mut self, requested: Incline) {
        if self.goal.is_none() {
            self.settle = self.settle_time;
        }
        self.goal = Some(requested);
    }

    /// Drops the goal.
    pub const fn cancel(&mut self) {
        self.goal = None;
        self.settle = Duration::ZERO;
    }

    /// The write was not confirmed and the goal stays: the next try waits
    /// [`INCLINE_RETRY_PAUSE`], so a machine that is busy for a moment does not use up every
    /// attempt at once.
    pub const fn retry_later(&mut self) {
        self.settle = INCLINE_RETRY_PAUSE;
    }

    /// Time passed. Any span is fine.
    pub const fn elapsed(&mut self, span: Duration) {
        self.settle = self.settle.saturating_sub(span);
    }

    /// What to do now. `known_target` is the incline target the machine accepted or announced
    /// last.
    #[must_use]
    pub fn next(
        &self,
        bounds: &InclineBounds,
        known_target: Option<Incline>,
    ) -> Next<BoundedIncline> {
        let Some(goal) = self.goal else {
            return Next::Idle;
        };
        if !self.settle.is_zero() {
            return Next::Wait;
        }
        let goal = bounds.resolve(goal).target;
        if known_target == Some(goal.incline()) {
            Next::Reached
        } else {
            Next::Write(goal)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::caps::{InclineLimits, SpeedGrid, SpeedLimits, UserCaps};

    const STEP: NonZeroU16 = DEFAULT_STEP;

    fn bounds(min: u16, max: u16, inc: u16, cap: u16) -> SpeedBounds {
        let caps = UserCaps::new(Speed::from_centi_kmh(cap), Incline::ZERO);
        let bounds = SpeedLimits::new(min, max, inc)
            .ok()
            .and_then(|limits| SpeedBounds::new(limits, &caps, SpeedGrid::Increment).ok());
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        bounds
    }

    fn step(bounds: &SpeedBounds, from: u16, goal: u16) -> u16 {
        ramp_step(bounds, from, bounds.at_or_below(goal), STEP).centi_kmh()
    }

    fn speed(value: u16) -> Option<Speed> {
        Some(Speed::from_centi_kmh(value))
    }

    fn write(next: Next<BoundedSpeed>) -> Option<u16> {
        match next {
            Next::Write(value) => Some(value.centi_kmh()),
            _ => None,
        }
    }

    #[test]
    fn rule_6_large_change_goes_one_step_at_a_time() {
        let bounds = bounds(100, 2000, 10, 2000);
        assert_eq!(step(&bounds, 910, 1670), 960);
        assert_eq!(step(&bounds, 1670, 910), 1620);
        // Walk the whole way: every write is one step, the last one lands on the goal.
        let mut at = 910;
        let mut writes = 0;
        while at != 1670 {
            let next = step(&bounds, at, 1670);
            assert!(next > at && next - at <= 50);
            at = next;
            writes += 1;
        }
        assert_eq!(writes, 16);
    }

    #[test]
    fn change_within_one_step_is_written_directly() {
        let bounds = bounds(100, 2000, 10, 2000);
        assert_eq!(step(&bounds, 1000, 1050), 1050);
        assert_eq!(step(&bounds, 1000, 1010), 1010);
        assert_eq!(step(&bounds, 1000, 950), 950);
        assert_eq!(step(&bounds, 1000, 1000), 1000);
        // One past the step is not.
        assert_eq!(step(&bounds, 1000, 1060), 1050);
        assert_eq!(step(&bounds, 1000, 940), 950);
    }

    #[test]
    fn off_grid_start_stays_within_one_step_in_both_directions() {
        let bounds = bounds(100, 2000, 10, 2000);
        // Measured 10.03 km/h: up snaps down (10.53 -> 10.50), down snaps up (9.53 -> 9.60).
        assert_eq!(step(&bounds, 1003, 1670), 1050);
        assert_eq!(step(&bounds, 1003, 500), 960);
    }

    #[test]
    fn step_smaller_than_the_increment_moves_one_increment() {
        let bounds = bounds(100, 2000, 100, 2000);
        assert_eq!(step(&bounds, 500, 900), 600);
        assert_eq!(step(&bounds, 900, 500), 800);
        // Off grid: still makes progress.
        assert_eq!(step(&bounds, 550, 900), 600);
        assert_eq!(step(&bounds, 550, 100), 500);
    }

    #[test]
    fn start_below_machine_minimum_is_raised_to_the_minimum() {
        let bounds = bounds(100, 2000, 10, 2000);
        assert_eq!(step(&bounds, 0, 1000), 100);
        assert_eq!(step(&bounds, 20, 100), 100);
    }

    #[test]
    fn rule_2_start_above_the_cap_never_writes_above_the_cap() {
        // The console set 19.0 km/h; the user cap is 12.0. The first write is the cap, a drop
        // larger than one step, because nothing above the cap may be written.
        let bounds = bounds(100, 2000, 10, 1200);
        assert_eq!(step(&bounds, 1900, 1200), 1200);
        assert_eq!(step(&bounds, 1900, 800), 1200);
        assert_eq!(step(&bounds, 1210, 800), 1160);
    }

    #[test]
    fn single_value_range_always_yields_that_value() {
        let bounds = bounds(500, 500, 10, 2000);
        for from in [0, 499, 500, 501, u16::MAX] {
            assert_eq!(step(&bounds, from, 500), 500);
        }
    }

    #[test]
    fn u16_extremes_do_not_overflow() {
        let bounds = bounds(0, u16::MAX, 1, u16::MAX);
        assert_eq!(step(&bounds, u16::MAX, 0), u16::MAX - 50);
        assert_eq!(step(&bounds, 0, u16::MAX), 50);
        assert_eq!(step(&bounds, u16::MAX - 10, u16::MAX), u16::MAX);
        let huge = NonZeroU16::MAX;
        assert_eq!(
            ramp_step(&bounds, 0, bounds.highest(), huge).centi_kmh(),
            u16::MAX
        );
        assert_eq!(
            ramp_step(&bounds, u16::MAX, bounds.lowest(), huge).centi_kmh(),
            0
        );
    }

    #[test]
    fn goal_from_other_bounds_is_re_bounded() {
        let wide = bounds(100, 2000, 10, 2000);
        let narrow = bounds(100, 2000, 10, 1200);
        let goal = wide.at_or_below(1900);
        assert_eq!(ramp_step(&narrow, 1180, goal, STEP).centi_kmh(), 1200);
    }

    #[test]
    fn rapid_taps_coalesce_into_one_write_of_the_latest_goal() {
        let bounds = bounds(100, 2000, 10, 2000);
        let mut plan = SpeedPlan::new(TargetConfig::default());
        assert_eq!(plan.next(&bounds, speed(1000), None), Next::Idle);
        for tap in [1010, 1020, 1030] {
            plan.request(Speed::from_centi_kmh(tap));
            plan.elapsed(Duration::from_millis(50));
            assert_eq!(plan.next(&bounds, speed(1000), None), Next::Wait);
        }
        assert_eq!(plan.goal(), speed(1030));
        // 150 ms have passed since the first tap; the settle time is 200 ms from that tap.
        plan.elapsed(Duration::from_millis(49));
        assert_eq!(plan.next(&bounds, speed(1000), None), Next::Wait);
        plan.elapsed(Duration::from_millis(1));
        assert_eq!(write(plan.next(&bounds, speed(1000), None)), Some(1030));
    }

    #[test]
    fn ramp_pause_runs_from_acceptance_and_ends_exactly_at_the_interval() {
        let bounds = bounds(100, 2000, 10, 2000);
        let mut plan = SpeedPlan::new(TargetConfig::default());
        plan.request_now(Speed::from_centi_kmh(1670));
        assert_eq!(write(plan.next(&bounds, speed(910), None)), Some(960));
        plan.accepted();
        plan.elapsed(Duration::ZERO);
        assert_eq!(plan.next(&bounds, speed(960), None), Next::Wait);
        plan.elapsed(Duration::from_secs(1) - Duration::from_nanos(1));
        assert_eq!(plan.next(&bounds, speed(960), None), Next::Wait);
        plan.elapsed(Duration::from_nanos(1));
        assert_eq!(write(plan.next(&bounds, speed(960), None)), Some(1010));
    }

    #[test]
    fn huge_time_step_yields_one_step_not_a_burst() {
        let bounds = bounds(100, 2000, 10, 2000);
        let mut plan = SpeedPlan::new(TargetConfig::default());
        plan.request(Speed::from_centi_kmh(1670));
        plan.elapsed(Duration::MAX);
        assert_eq!(write(plan.next(&bounds, speed(910), None)), Some(960));
        plan.accepted();
        plan.elapsed(Duration::MAX);
        plan.elapsed(Duration::MAX);
        assert_eq!(write(plan.next(&bounds, speed(960), None)), Some(1010));
    }

    #[test]
    fn zero_interval_and_zero_settle_write_at_once_but_still_one_step() {
        let bounds = bounds(100, 2000, 10, 2000);
        let config = TargetConfig {
            ramp: RampConfig {
                step: STEP,
                interval: Duration::ZERO,
            },
            settle: Duration::ZERO,
        };
        let mut plan = SpeedPlan::new(config);
        plan.request(Speed::from_centi_kmh(1670));
        assert_eq!(write(plan.next(&bounds, speed(910), None)), Some(960));
        plan.accepted();
        assert_eq!(write(plan.next(&bounds, speed(960), None)), Some(1010));
    }

    #[test]
    fn plan_reports_reached_only_against_a_target_the_machine_confirmed() {
        let bounds = bounds(100, 2000, 10, 2000);
        let mut plan = SpeedPlan::new(TargetConfig::default());
        plan.request_now(Speed::from_centi_kmh(1000));
        assert_eq!(plan.next(&bounds, speed(1000), None), Next::Reached);
        // A measured speed equal to the goal proves nothing about the machine's target: the
        // belt may be passing through on its way elsewhere. The goal is written.
        assert_eq!(write(plan.next(&bounds, None, speed(1000))), Some(1000));
        // Nothing reported yet: nothing to ramp from, so nothing is written.
        assert_eq!(plan.next(&bounds, None, None), Next::Wait);
        // The known target wins over the measured speed as the start of the ramp.
        plan.request_now(Speed::from_centi_kmh(1670));
        assert_eq!(
            write(plan.next(&bounds, speed(1200), speed(300))),
            Some(1250)
        );
    }

    #[test]
    fn goal_is_clamped_by_the_bounds_in_force_when_it_is_written() {
        let mut plan = SpeedPlan::new(TargetConfig::default());
        plan.request_now(Speed::from_centi_kmh(1670));
        let capped = bounds(100, 2000, 10, 1000);
        assert_eq!(write(plan.next(&capped, speed(980), None)), Some(1000));
        assert_eq!(plan.next(&capped, speed(1000), None), Next::Reached);
    }

    #[test]
    fn cancel_drops_the_goal_but_keeps_the_ramp_pause() {
        let bounds = bounds(100, 2000, 10, 2000);
        let mut plan = SpeedPlan::new(TargetConfig::default());
        plan.request_now(Speed::from_centi_kmh(1670));
        plan.accepted();
        plan.cancel();
        assert_eq!(plan.goal(), None);
        assert_eq!(plan.next(&bounds, speed(960), None), Next::Idle);
        plan.request_now(Speed::from_centi_kmh(1670));
        assert_eq!(plan.next(&bounds, speed(960), None), Next::Wait);
    }

    #[test]
    fn incline_plan_coalesces_and_writes_the_clamped_goal_without_ramp() {
        let caps = UserCaps::new(Speed::ZERO, Incline::from_deci_percent(100));
        let bounds = InclineLimits::new(0, 150, 5)
            .ok()
            .and_then(|limits| InclineBounds::new(limits, &caps).ok());
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        let mut plan = InclinePlan::new(TargetConfig::default());
        assert_eq!(plan.next(&bounds, None), Next::Idle);
        plan.request(Incline::from_deci_percent(20));
        plan.request(Incline::from_deci_percent(148));
        assert_eq!(plan.goal(), Some(Incline::from_deci_percent(148)));
        assert_eq!(plan.next(&bounds, None), Next::Wait);
        plan.elapsed(Duration::from_millis(200));
        let next = plan.next(&bounds, Some(Incline::ZERO));
        assert!(matches!(next, Next::Write(value) if value.deci_percent() == 100));
        assert_eq!(
            plan.next(&bounds, Some(Incline::from_deci_percent(100))),
            Next::Reached
        );
        plan.cancel();
        assert_eq!(plan.next(&bounds, None), Next::Idle);
    }

    #[test]
    fn incline_retry_waits_a_second_and_not_a_tick_less() {
        let caps = UserCaps::new(Speed::ZERO, Incline::from_deci_percent(100));
        let bounds = InclineLimits::new(0, 150, 5)
            .ok()
            .and_then(|limits| InclineBounds::new(limits, &caps).ok());
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        let mut plan = InclinePlan::new(TargetConfig::default());
        plan.request(Incline::from_deci_percent(20));
        plan.elapsed(Duration::from_millis(200));
        assert!(matches!(plan.next(&bounds, None), Next::Write(_)));
        plan.retry_later();
        assert_eq!(plan.next(&bounds, None), Next::Wait);
        plan.elapsed(Duration::from_millis(999));
        assert_eq!(plan.next(&bounds, None), Next::Wait);
        plan.elapsed(Duration::from_millis(1));
        assert!(matches!(plan.next(&bounds, None), Next::Write(_)));
        // A dropped goal leaves no pause behind for the next one, which has its settle time.
        plan.retry_later();
        plan.cancel();
        plan.request(Incline::from_deci_percent(30));
        plan.elapsed(Duration::from_millis(200));
        assert!(matches!(plan.next(&bounds, None), Next::Write(_)));
    }

    #[test]
    fn ramp_rate_is_clamped_at_both_limits() {
        let rate = |value| RampRate::from_centi_kmh_per_s(value).centi_kmh_per_s();
        // Minimum, one below, zero.
        assert_eq!(rate(10), 10);
        assert_eq!(rate(9), 10);
        assert_eq!(rate(0), 10);
        // Maximum, one above, the largest value.
        assert_eq!(rate(300), 300);
        assert_eq!(rate(301), 300);
        assert_eq!(rate(u16::MAX), 300);
        // Inside the range nothing changes.
        assert_eq!(rate(11), 11);
        assert_eq!(rate(299), 299);
        assert_eq!(RampRate::MIN.centi_kmh_per_s(), 10);
        assert_eq!(RampRate::MAX.centi_kmh_per_s(), 300);
    }

    #[test]
    fn slowest_rate_reaches_an_off_grid_goal_exactly_on_a_fine_grid() {
        // 0.01 km/h increment: each write moves 0.10 km/h, the last one is shortened.
        let bounds = bounds(100, 2000, 1, 2000);
        let step = RampConfig::from_rate(RampRate::MIN).step;
        let goal = bounds.at_or_below(1033);
        let mut from = 1000;
        let mut writes = Vec::new();
        while from != 1033 && writes.len() < 10 {
            from = ramp_step(&bounds, from, goal, step).centi_kmh();
            writes.push(from);
        }
        assert_eq!(writes, [1010, 1020, 1030, 1033]);
        assert_eq!(ramp_step(&bounds, 1033, goal, step).centi_kmh(), 1033);
    }

    #[test]
    fn signed_ramp_rate_saturates_for_negative_and_oversized_values() {
        let rate = |value| RampRate::saturating_from_i32(value).centi_kmh_per_s();
        assert_eq!(rate(-1), 10);
        assert_eq!(rate(i32::MIN), 10);
        assert_eq!(rate(0), 10);
        assert_eq!(rate(9), 10);
        assert_eq!(rate(10), 10);
        assert_eq!(rate(150), 150);
        assert_eq!(rate(300), 300);
        assert_eq!(rate(301), 300);
        // One past `u16::MAX` must not wrap around to a small value.
        assert_eq!(rate(65_536 + 150), 300);
        assert_eq!(rate(i32::MAX), 300);
    }

    #[test]
    fn default_ramp_rate_setting_is_one_kmh_per_second() {
        assert_eq!(RampRate::default(), RampRate::DEFAULT);
        assert_eq!(RampRate::DEFAULT.centi_kmh_per_s(), 100);
        let ramp = RampConfig::from_rate(RampRate::DEFAULT);
        assert_eq!(ramp.step.get(), 100);
        assert_eq!(ramp.interval, Duration::from_secs(1));
    }

    #[test]
    fn ramp_from_a_rate_writes_once_per_second_at_both_limits() {
        for rate in [RampRate::MIN, RampRate::MAX] {
            let ramp = RampConfig::from_rate(rate);
            assert_eq!(ramp.step.get(), rate.centi_kmh_per_s());
            assert_eq!(ramp.interval, Duration::from_secs(1));
        }
    }

    #[test]
    fn ramp_changed_mid_ramp_continues_from_the_known_target_at_the_new_step() {
        let bounds = bounds(100, 2000, 10, 2000);
        let mut plan = SpeedPlan::new(TargetConfig::default());
        plan.request_now(Speed::from_centi_kmh(1670));
        assert_eq!(write(plan.next(&bounds, speed(910), None)), Some(960));
        plan.accepted();
        // Faster, during the ramp pause: nothing is brought forward.
        plan.set_ramp(RampConfig::from_rate(RampRate::MAX));
        assert_eq!(plan.goal(), speed(1670));
        assert_eq!(plan.next(&bounds, speed(960), None), Next::Wait);
        plan.elapsed(Duration::from_secs(1));
        // One step of the new size from where the machine is: no jump to the goal.
        assert_eq!(write(plan.next(&bounds, speed(960), None)), Some(1260));
        plan.accepted();
        // Slower again.
        plan.set_ramp(RampConfig::from_rate(RampRate::MIN));
        plan.elapsed(Duration::from_secs(1));
        assert_eq!(write(plan.next(&bounds, speed(1260), None)), Some(1270));
    }

    #[test]
    fn ramp_changed_mid_ramp_never_passes_the_cap() {
        let bounds = bounds(100, 2000, 10, 1200);
        let mut plan = SpeedPlan::new(TargetConfig::default());
        plan.request_now(Speed::from_centi_kmh(1670));
        plan.set_ramp(RampConfig::from_rate(RampRate::MAX));
        assert_eq!(write(plan.next(&bounds, speed(1100), None)), Some(1200));
        assert_eq!(plan.next(&bounds, speed(1200), None), Next::Reached);
    }

    #[test]
    fn shorter_interval_cuts_a_running_ramp_pause_and_a_longer_one_does_not_extend_it() {
        let bounds = bounds(100, 2000, 10, 2000);
        let mut plan = SpeedPlan::new(TargetConfig::default());
        plan.request_now(Speed::from_centi_kmh(1670));
        plan.accepted();
        let quick = RampConfig {
            step: STEP,
            interval: Duration::from_millis(300),
        };
        plan.set_ramp(quick);
        assert_eq!(plan.ramp(), quick);
        plan.elapsed(Duration::from_millis(299));
        assert_eq!(plan.next(&bounds, speed(960), None), Next::Wait);
        plan.elapsed(Duration::from_millis(1));
        assert_eq!(write(plan.next(&bounds, speed(960), None)), Some(1010));
        // A longer interval applies from the next accepted write, not to a pause that is over.
        plan.set_ramp(RampConfig {
            step: STEP,
            interval: Duration::from_secs(5),
        });
        assert_eq!(write(plan.next(&bounds, speed(960), None)), Some(1010));
    }

    #[test]
    fn default_ramp_is_half_a_kmh_per_second() {
        let ramp = RampConfig::default();
        assert_eq!(ramp.step.get(), 50);
        assert_eq!(ramp.interval, Duration::from_secs(1));
    }
}
