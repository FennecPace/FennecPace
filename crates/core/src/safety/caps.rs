//! User caps, machine limits, and the bounds every written target must lie in (safety rule 2).
//!
//! Three steps, each a type:
//!
//! 1. [`UserCaps`]: the highest speed and incline the user allows. **There is no default.** The
//!    app has been tried on very few treadmills, so any built-in number would be a guess about
//!    what is safe for a person on a belt. The caller must supply caps, taken from the user's settings.
//! 2. [`SpeedLimits`] and [`InclineLimits`]: what the machine reports in its supported range
//!    characteristics, made safe to compute with (a zero increment is replaced, an inverted
//!    range is rejected).
//! 3. [`SpeedBounds`] and [`InclineBounds`]: limits and caps combined. They are the only source
//!    of [`BoundedSpeed`] and [`BoundedIncline`] values, and
//!    [`LinkGate::authorize`](crate::safety::link::LinkGate::authorize) accepts nothing else.
//!    A value of those types is therefore inside the machine range and at or below the user cap,
//!    by construction, and an incline is also on the machine's increment grid.
//!
//! Speed is written exactly as asked ([`SpeedGrid::Exact`]): a machine whose belt moves in other
//! steps than it reports rounds better by itself than the app can for it. Only a machine that
//! refuses such a value gets its own increment grid ([`SpeedGrid::Increment`]).
//!
//! Snapping never rounds up: a request is moved down to the grid, so the belt is never set
//! faster or steeper than asked, and never past a cap or the machine maximum. The one exception
//! is a request below the machine minimum, which is raised to the minimum and reported as
//! [`Adjustment::MachineMinimum`].
//!
//! All arithmetic is integer, in FTMS units (0.01 km/h, 0.1 %), widened to `i32` so no
//! intermediate value can overflow.

use std::fmt;
use std::num::NonZeroU16;

use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::session::RangeReport;

use crate::units::{Incline, Speed};

/// The highest speed and incline the app may ever write, set by the user.
///
/// Deliberately has no `Default`: see the [module documentation](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UserCaps {
    max_speed: Speed,
    max_incline: Incline,
}

impl UserCaps {
    /// Caps from the user's settings.
    #[must_use]
    pub const fn new(max_speed: Speed, max_incline: Incline) -> Self {
        Self {
            max_speed,
            max_incline,
        }
    }

    /// Highest speed that may be written.
    #[must_use]
    pub const fn max_speed(&self) -> Speed {
        self.max_speed
    }

    /// Highest incline that may be written.
    #[must_use]
    pub const fn max_incline(&self) -> Incline {
        self.max_incline
    }
}

/// Why a reported machine range cannot be used. Nothing is written on an axis without limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LimitsError {
    /// The machine did not report a range.
    Absent,
    /// The reported value has the wrong length or values that do not fit the unit.
    Malformed,
    /// The reported minimum is above the reported maximum.
    Inverted,
}

impl fmt::Display for LimitsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Absent => "machine reported no range",
            Self::Malformed => "machine reported a malformed range",
            Self::Inverted => "machine reported a range with minimum above maximum",
        })
    }
}

impl std::error::Error for LimitsError {}

/// The user cap lies below the machine minimum, so no value satisfies both. Nothing is written
/// on that axis until the cap is raised (safety rule 2 outranks being able to control).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CapBelowMachineMinimum;

impl fmt::Display for CapBelowMachineMinimum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("user cap is below the machine minimum")
    }
}

impl std::error::Error for CapBelowMachineMinimum {}

/// The increment used when a machine reports zero: one unit of the characteristic's resolution.
const ASSUMED_INCREMENT: NonZeroU16 = NonZeroU16::MIN;

fn increment_or_assumed(increment: u16) -> (NonZeroU16, bool) {
    match NonZeroU16::new(increment) {
        Some(increment) => (increment, false),
        None => (ASSUMED_INCREMENT, true),
    }
}

/// The speed range a machine reports (`0x2AD4`), in 0.01 km/h.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpeedLimits {
    minimum: u16,
    maximum: u16,
    increment: NonZeroU16,
    increment_assumed: bool,
}

impl SpeedLimits {
    /// Limits from raw reported values.
    ///
    /// A zero increment, as a broken machine may report, is replaced by 0.01 km/h and flagged
    /// in [`SpeedLimits::increment_assumed`]: minimum and maximum are still trustworthy bounds.
    /// `minimum == maximum` is a valid one-value range.
    ///
    /// # Errors
    ///
    /// [`LimitsError::Inverted`] if `minimum > maximum`.
    pub const fn new(minimum: u16, maximum: u16, increment: u16) -> Result<Self, LimitsError> {
        if minimum > maximum {
            return Err(LimitsError::Inverted);
        }
        let (increment, increment_assumed) = match NonZeroU16::new(increment) {
            Some(increment) => (increment, false),
            None => (ASSUMED_INCREMENT, true),
        };
        Ok(Self {
            minimum,
            maximum,
            increment,
            increment_assumed,
        })
    }

    /// Limits from what the session read.
    ///
    /// # Errors
    ///
    /// [`LimitsError`] if the range is absent, malformed or inverted.
    pub fn from_report(report: &RangeReport<SpeedRange>) -> Result<Self, LimitsError> {
        match *report {
            RangeReport::Absent => Err(LimitsError::Absent),
            RangeReport::Malformed => Err(LimitsError::Malformed),
            RangeReport::Valid(range) => {
                Self::new(range.minimum(), range.maximum(), range.increment())
            }
            RangeReport::Invalid {
                minimum,
                maximum,
                increment,
            } => match (u16::try_from(minimum), u16::try_from(maximum)) {
                (Ok(minimum), Ok(maximum)) => Self::new(minimum, maximum, increment),
                _ => Err(LimitsError::Malformed),
            },
        }
    }

    /// Lowest speed the machine accepts.
    #[must_use]
    pub const fn minimum(&self) -> Speed {
        Speed::from_centi_kmh(self.minimum)
    }

    /// Highest speed the machine accepts.
    #[must_use]
    pub const fn maximum(&self) -> Speed {
        Speed::from_centi_kmh(self.maximum)
    }

    /// Smallest speed step, in 0.01 km/h. Never zero.
    #[must_use]
    pub const fn increment(&self) -> NonZeroU16 {
        self.increment
    }

    /// Whether the machine reported a zero increment and 0.01 km/h is used instead.
    #[must_use]
    pub const fn increment_assumed(&self) -> bool {
        self.increment_assumed
    }
}

/// The incline range a machine reports (`0x2AD5`), in 0.1 %.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InclineLimits {
    minimum: i16,
    maximum: i16,
    increment: NonZeroU16,
    increment_assumed: bool,
}

impl InclineLimits {
    /// Limits from raw reported values. A zero increment is replaced by 0.1 % and flagged, as
    /// for [`SpeedLimits::new`].
    ///
    /// # Errors
    ///
    /// [`LimitsError::Inverted`] if `minimum > maximum`.
    pub fn new(minimum: i16, maximum: i16, increment: u16) -> Result<Self, LimitsError> {
        if minimum > maximum {
            return Err(LimitsError::Inverted);
        }
        let (increment, increment_assumed) = increment_or_assumed(increment);
        Ok(Self {
            minimum,
            maximum,
            increment,
            increment_assumed,
        })
    }

    /// Limits from what the session read.
    ///
    /// # Errors
    ///
    /// [`LimitsError`] if the range is absent, malformed or inverted.
    pub fn from_report(report: &RangeReport<InclinationRange>) -> Result<Self, LimitsError> {
        match *report {
            RangeReport::Absent => Err(LimitsError::Absent),
            RangeReport::Malformed => Err(LimitsError::Malformed),
            RangeReport::Valid(range) => {
                Self::new(range.minimum(), range.maximum(), range.increment())
            }
            RangeReport::Invalid {
                minimum,
                maximum,
                increment,
            } => match (i16::try_from(minimum), i16::try_from(maximum)) {
                (Ok(minimum), Ok(maximum)) => Self::new(minimum, maximum, increment),
                _ => Err(LimitsError::Malformed),
            },
        }
    }

    /// Lowest incline the machine accepts.
    #[must_use]
    pub const fn minimum(&self) -> Incline {
        Incline::from_deci_percent(self.minimum)
    }

    /// Highest incline the machine accepts.
    #[must_use]
    pub const fn maximum(&self) -> Incline {
        Incline::from_deci_percent(self.maximum)
    }

    /// Smallest incline step, in 0.1 %. Never zero.
    #[must_use]
    pub const fn increment(&self) -> NonZeroU16 {
        self.increment
    }

    /// Whether the machine reported a zero increment and 0.1 % is used instead.
    #[must_use]
    pub const fn increment_assumed(&self) -> bool {
        self.increment_assumed
    }
}

/// Why the value that will be sent differs from the value that was asked for.
///
/// When several apply, the limit is reported rather than the snap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Adjustment {
    /// Lowered to the user cap.
    UserCap,
    /// Lowered to the machine maximum.
    MachineMaximum,
    /// Raised to the machine minimum.
    MachineMinimum,
    /// Moved down to the machine's increment grid.
    Increment,
}

/// The writable values of one axis: the grid `low + k * increment`, up to `high`.
///
/// Invariants: `low <= high`, `increment >= 1`, and `high` is on the grid. All values come from
/// 16-bit fields, so every difference and sum below fits in `i32` with room to spare; the
/// saturating operations only state that no overflow path exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Grid {
    low: i32,
    high: i32,
    increment: i32,
    /// The lower of machine maximum and user cap, before snapping.
    ceiling: i32,
    cap_is_ceiling: bool,
}

impl Grid {
    fn new(
        minimum: i32,
        maximum: i32,
        increment: NonZeroU16,
        cap: i32,
    ) -> Result<Self, CapBelowMachineMinimum> {
        let ceiling = maximum.min(cap);
        if ceiling < minimum {
            return Err(CapBelowMachineMinimum);
        }
        let increment = i32::from(increment.get());
        let steps = ceiling.saturating_sub(minimum) / increment;
        // Unverified against FTMS 1.0 spec: that the increment grid starts at the range minimum.
        // Whatever the machine does, every grid value lies inside its reported range.
        let high = minimum.saturating_add(steps.saturating_mul(increment));
        Ok(Self {
            low: minimum,
            high,
            increment,
            ceiling,
            cap_is_ceiling: cap < maximum,
        })
    }

    /// The highest grid value at or below `value`, or `low` if `value` is below the grid.
    fn at_or_below(&self, value: i32) -> i32 {
        let value = value.clamp(self.low, self.high);
        let steps = value.saturating_sub(self.low) / self.increment;
        self.low
            .saturating_add(steps.saturating_mul(self.increment))
    }

    /// The lowest grid value at or above `value`, or `high` if `value` is above the grid.
    fn at_or_above(&self, value: i32) -> i32 {
        let value = value.clamp(self.low, self.high);
        let offset = value.saturating_sub(self.low);
        let steps = offset.saturating_add(self.increment.saturating_sub(1)) / self.increment;
        self.low
            .saturating_add(steps.saturating_mul(self.increment))
            .min(self.high)
    }

    fn resolve(&self, requested: i32) -> (i32, Option<Adjustment>) {
        let target = self.at_or_below(requested);
        let adjustment = if requested > self.ceiling {
            Some(if self.cap_is_ceiling {
                Adjustment::UserCap
            } else {
                Adjustment::MachineMaximum
            })
        } else if requested < self.low {
            Some(Adjustment::MachineMinimum)
        } else if target != requested {
            Some(Adjustment::Increment)
        } else {
            None
        };
        (target, adjustment)
    }
}

/// A speed that may be written: inside the machine range, at or below the user cap, and on the
/// grid of the bounds. Only [`SpeedBounds`] creates one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BoundedSpeed(u16);

impl BoundedSpeed {
    /// The value in 0.01 km/h.
    #[must_use]
    pub const fn centi_kmh(self) -> u16 {
        self.0
    }

    /// The value as a [`Speed`].
    #[must_use]
    pub const fn speed(self) -> Speed {
        Speed::from_centi_kmh(self.0)
    }
}

/// An incline that may be written. Only [`InclineBounds`] creates one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BoundedIncline(i16);

impl BoundedIncline {
    /// The value in 0.1 %.
    #[must_use]
    pub const fn deci_percent(self) -> i16 {
        self.0
    }

    /// The value as an [`Incline`].
    #[must_use]
    pub const fn incline(self) -> Incline {
        Incline::from_deci_percent(self.0)
    }
}

/// A requested speed and what will be sent for it. Makes every clamp visible (never
/// silently).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResolvedSpeed {
    /// What was asked for.
    pub requested: Speed,
    /// What will be sent (as the end of a ramp, if the change is large).
    pub target: BoundedSpeed,
    /// Why the two differ, or `None` if they are equal.
    pub adjustment: Option<Adjustment>,
}

/// A requested incline and what will be sent for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResolvedIncline {
    /// What was asked for.
    pub requested: Incline,
    /// What will be sent.
    pub target: BoundedIncline,
    /// Why the two differ, or `None` if they are equal.
    pub adjustment: Option<Adjustment>,
}

/// Which speeds between the bounds may be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SpeedGrid {
    /// Every 0.01 km/h, the resolution of FTMS.
    #[default]
    Exact,
    /// Only the machine's minimum plus whole increments.
    Increment,
}

/// The speeds that may be written to one machine under one set of caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SpeedBounds {
    grid: Grid,
    limits: SpeedLimits,
}

impl SpeedBounds {
    /// Combines machine limits and the user's speed cap, for speeds on `grid`.
    ///
    /// A cap above the machine maximum has no effect: the machine maximum bounds.
    ///
    /// # Errors
    ///
    /// [`CapBelowMachineMinimum`] if no speed satisfies both.
    pub fn new(
        limits: SpeedLimits,
        caps: &UserCaps,
        grid: SpeedGrid,
    ) -> Result<Self, CapBelowMachineMinimum> {
        let grid = Grid::new(
            i32::from(limits.minimum),
            i32::from(limits.maximum),
            match grid {
                SpeedGrid::Exact => NonZeroU16::MIN,
                SpeedGrid::Increment => limits.increment,
            },
            i32::from(caps.max_speed.centi_kmh()),
        )?;
        Ok(Self { grid, limits })
    }

    fn bounded(&self, value: i32) -> BoundedSpeed {
        // `value` comes from the grid, which lies inside the `u16` limits; the fallback is the
        // machine minimum, itself a writable value, and is never reached.
        BoundedSpeed(u16::try_from(value).unwrap_or(self.limits.minimum))
    }

    /// The machine limits these bounds were built from.
    #[must_use]
    pub const fn limits(&self) -> &SpeedLimits {
        &self.limits
    }

    /// The lowest writable speed: the machine minimum.
    #[must_use]
    pub fn lowest(&self) -> BoundedSpeed {
        self.bounded(self.grid.low)
    }

    /// The highest writable speed: the top grid value under both machine maximum and cap.
    #[must_use]
    pub fn highest(&self) -> BoundedSpeed {
        self.bounded(self.grid.high)
    }

    /// Whether `speed` (0.01 km/h) lies between [`Self::lowest`] and [`Self::highest`].
    #[must_use]
    pub fn contains(&self, speed: u16) -> bool {
        (self.grid.low..=self.grid.high).contains(&i32::from(speed))
    }

    /// The highest writable speed at or below `speed` (0.01 km/h); the lowest writable speed if
    /// there is none.
    #[must_use]
    pub fn at_or_below(&self, speed: u16) -> BoundedSpeed {
        self.bounded(self.grid.at_or_below(i32::from(speed)))
    }

    /// The lowest writable speed at or above `speed` (0.01 km/h); the highest writable speed if
    /// there is none. Never above the cap or the machine maximum.
    #[must_use]
    pub fn at_or_above(&self, speed: u16) -> BoundedSpeed {
        self.bounded(self.grid.at_or_above(i32::from(speed)))
    }

    /// Clamps and snaps a request and says what happened to it.
    #[must_use]
    pub fn resolve(&self, requested: Speed) -> ResolvedSpeed {
        let (target, adjustment) = self.grid.resolve(i32::from(requested.centi_kmh()));
        ResolvedSpeed {
            requested,
            target: self.bounded(target),
            adjustment,
        }
    }
}

/// The inclines that may be written to one machine under one set of caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InclineBounds {
    grid: Grid,
    limits: InclineLimits,
}

impl InclineBounds {
    /// Combines machine limits and the user's incline cap. The cap bounds the incline from
    /// above only; the lower bound is the machine minimum, which may be a decline.
    ///
    /// # Errors
    ///
    /// [`CapBelowMachineMinimum`] if no incline satisfies both.
    pub fn new(limits: InclineLimits, caps: &UserCaps) -> Result<Self, CapBelowMachineMinimum> {
        let grid = Grid::new(
            i32::from(limits.minimum),
            i32::from(limits.maximum),
            limits.increment,
            i32::from(caps.max_incline.deci_percent()),
        )?;
        Ok(Self { grid, limits })
    }

    fn bounded(&self, value: i32) -> BoundedIncline {
        // As for `SpeedBounds::bounded`: the fallback is writable and never reached.
        BoundedIncline(i16::try_from(value).unwrap_or(self.limits.minimum))
    }

    /// The machine limits these bounds were built from.
    #[must_use]
    pub const fn limits(&self) -> &InclineLimits {
        &self.limits
    }

    /// The lowest writable incline: the machine minimum.
    #[must_use]
    pub fn lowest(&self) -> BoundedIncline {
        self.bounded(self.grid.low)
    }

    /// The highest writable incline.
    #[must_use]
    pub fn highest(&self) -> BoundedIncline {
        self.bounded(self.grid.high)
    }

    /// The writable incline closest to a level deck (0.0 %).
    ///
    /// That is 0.0 % wherever the machine can be set to it. If the machine's minimum is above
    /// zero it is that minimum; if the cap or the machine's maximum is below zero it is the
    /// highest writable decline. On a grid without a zero, the value next to zero; of two
    /// equally close ones, the one above.
    #[must_use]
    pub fn level(&self) -> BoundedIncline {
        let below = self.grid.at_or_below(0);
        let above = self.grid.at_or_above(0);
        self.bounded(if above.abs() <= below.abs() {
            above
        } else {
            below
        })
    }

    /// Whether `incline` (0.1 %) lies between [`Self::lowest`] and [`Self::highest`].
    #[must_use]
    pub fn contains(&self, incline: i16) -> bool {
        (self.grid.low..=self.grid.high).contains(&i32::from(incline))
    }

    /// Clamps and snaps a request and says what happened to it.
    #[must_use]
    pub fn resolve(&self, requested: Incline) -> ResolvedIncline {
        let (target, adjustment) = self.grid.resolve(i32::from(requested.deci_percent()));
        ResolvedIncline {
            requested,
            target: self.bounded(target),
            adjustment,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(speed: u16, incline: i16) -> UserCaps {
        UserCaps::new(
            Speed::from_centi_kmh(speed),
            Incline::from_deci_percent(incline),
        )
    }

    fn speed_bounds(min: u16, max: u16, inc: u16, cap: u16) -> SpeedBounds {
        let bounds = SpeedLimits::new(min, max, inc)
            .ok()
            .and_then(|limits| SpeedBounds::new(limits, &caps(cap, 0), SpeedGrid::Increment).ok());
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        bounds
    }

    fn incline_bounds(min: i16, max: i16, inc: u16, cap: i16) -> InclineBounds {
        let bounds = InclineLimits::new(min, max, inc)
            .ok()
            .and_then(|limits| InclineBounds::new(limits, &caps(0, cap)).ok());
        let Some(bounds) = bounds else {
            unreachable!("test bounds are valid")
        };
        bounds
    }

    fn resolve(bounds: &SpeedBounds, requested: u16) -> (u16, Option<Adjustment>) {
        let resolved = bounds.resolve(Speed::from_centi_kmh(requested));
        assert_eq!(resolved.requested.centi_kmh(), requested);
        (resolved.target.centi_kmh(), resolved.adjustment)
    }

    /// A machine that counts in miles: 0.80 to 19.32 km/h in steps of 0.16, cap 16 km/h.
    #[test]
    fn exact_speeds_keep_their_value_and_still_end_at_the_limits() {
        let bounds = |cap| {
            SpeedLimits::new(80, 1932, 16)
                .ok()
                .and_then(|limits| SpeedBounds::new(limits, &caps(cap, 0), SpeedGrid::Exact).ok())
                .unwrap_or_else(|| unreachable!("test bounds are valid"))
        };
        let capped = bounds(1600);
        assert_eq!(resolve(&capped, 1201), (1201, None));
        assert_eq!(resolve(&capped, 80), (80, None));
        assert_eq!(resolve(&capped, 79), (80, Some(Adjustment::MachineMinimum)));
        assert_eq!(resolve(&capped, 1600), (1600, None));
        assert_eq!(resolve(&capped, 1601), (1600, Some(Adjustment::UserCap)));
        assert_eq!(
            resolve(&bounds(2000), 1933),
            (1932, Some(Adjustment::MachineMaximum))
        );
    }

    #[test]
    fn rule_2_request_above_user_cap_is_lowered_to_the_cap_and_says_so() {
        let bounds = speed_bounds(100, 2000, 10, 1800);
        assert_eq!(resolve(&bounds, 1800), (1800, None));
        assert_eq!(resolve(&bounds, 1801), (1800, Some(Adjustment::UserCap)));
        assert_eq!(
            resolve(&bounds, u16::MAX),
            (1800, Some(Adjustment::UserCap))
        );
        assert_eq!(bounds.highest().centi_kmh(), 1800);
    }

    #[test]
    fn rule_2_request_outside_machine_range_is_clamped_into_it() {
        let bounds = speed_bounds(100, 2000, 10, 2400);
        assert_eq!(resolve(&bounds, 2000), (2000, None));
        assert_eq!(
            resolve(&bounds, 2001),
            (2000, Some(Adjustment::MachineMaximum))
        );
        assert_eq!(resolve(&bounds, 100), (100, None));
        assert_eq!(
            resolve(&bounds, 99),
            (100, Some(Adjustment::MachineMinimum))
        );
        assert_eq!(resolve(&bounds, 0), (100, Some(Adjustment::MachineMinimum)));
    }

    #[test]
    fn cap_above_machine_maximum_has_no_effect() {
        let bounds = speed_bounds(100, 2000, 10, u16::MAX);
        assert_eq!(bounds.highest().centi_kmh(), 2000);
        assert_eq!(
            resolve(&bounds, u16::MAX),
            (2000, Some(Adjustment::MachineMaximum))
        );
    }

    #[test]
    fn cap_equal_to_machine_minimum_leaves_one_value_and_one_below_leaves_none() {
        let bounds = speed_bounds(100, 2000, 10, 100);
        assert_eq!(bounds.lowest(), bounds.highest());
        assert_eq!(resolve(&bounds, 1500), (100, Some(Adjustment::UserCap)));

        let limits = SpeedLimits::new(100, 2000, 10);
        assert_eq!(
            limits.map(|limits| SpeedBounds::new(limits, &caps(99, 0), SpeedGrid::Increment)),
            Ok(Err(CapBelowMachineMinimum))
        );
        let limits = InclineLimits::new(10, 150, 5);
        assert_eq!(
            limits.map(|limits| InclineBounds::new(limits, &caps(0, 9))),
            Ok(Err(CapBelowMachineMinimum))
        );
    }

    #[test]
    fn snapping_goes_down_never_up() {
        let bounds = speed_bounds(100, 2000, 10, 2000);
        assert_eq!(resolve(&bounds, 1099), (1090, Some(Adjustment::Increment)));
        assert_eq!(resolve(&bounds, 1091), (1090, Some(Adjustment::Increment)));
        assert_eq!(bounds.at_or_below(1099).centi_kmh(), 1090);
        assert_eq!(bounds.at_or_above(1091).centi_kmh(), 1100);
        assert_eq!(bounds.at_or_above(1090).centi_kmh(), 1090);
    }

    #[test]
    fn off_grid_cap_and_maximum_are_never_exceeded_by_snapping() {
        // Grid 1.00, 1.50, 2.00 ...; cap 17.30 lies between 17.00 and 17.50.
        let bounds = speed_bounds(100, 2000, 50, 1730);
        assert_eq!(bounds.highest().centi_kmh(), 1700);
        assert_eq!(resolve(&bounds, 1720), (1700, Some(Adjustment::Increment)));
        assert_eq!(resolve(&bounds, 1731), (1700, Some(Adjustment::UserCap)));
        assert_eq!(bounds.at_or_above(1701).centi_kmh(), 1700);
        // Machine maximum 20.20 is off the grid: the top writable value is 20.00.
        let bounds = speed_bounds(100, 2020, 50, 3000);
        assert_eq!(bounds.highest().centi_kmh(), 2000);
        assert_eq!(bounds.at_or_above(2010).centi_kmh(), 2000);
        assert!(!bounds.contains(2020));
    }

    #[test]
    fn range_with_minimum_equal_to_maximum_has_exactly_one_value() {
        let bounds = speed_bounds(500, 500, 10, 2000);
        assert_eq!(bounds.lowest().centi_kmh(), 500);
        assert_eq!(bounds.highest().centi_kmh(), 500);
        assert_eq!(resolve(&bounds, 0), (500, Some(Adjustment::MachineMinimum)));
        assert_eq!(resolve(&bounds, 500), (500, None));
        assert_eq!(
            resolve(&bounds, 501),
            (500, Some(Adjustment::MachineMaximum))
        );
        assert_eq!(bounds.at_or_above(0).centi_kmh(), 500);
        assert_eq!(bounds.at_or_below(u16::MAX).centi_kmh(), 500);
    }

    #[test]
    fn zero_increment_is_replaced_by_one_unit_and_flagged() {
        let limits = SpeedLimits::new(100, 2000, 0);
        assert_eq!(limits.map(|l| l.increment().get()), Ok(1));
        assert_eq!(limits.map(|l| l.increment_assumed()), Ok(true));
        let bounds = speed_bounds(100, 2000, 0, 1800);
        assert_eq!(resolve(&bounds, 1234), (1234, None));
        assert_eq!(resolve(&bounds, 1900), (1800, Some(Adjustment::UserCap)));

        let limits = InclineLimits::new(0, 150, 0);
        assert_eq!(limits.map(|l| l.increment().get()), Ok(1));
        assert_eq!(limits.map(|l| l.increment_assumed()), Ok(true));
        assert_eq!(
            SpeedLimits::new(100, 2000, 10).map(|l| l.increment_assumed()),
            Ok(false)
        );
    }

    #[test]
    fn inverted_range_is_rejected() {
        assert_eq!(SpeedLimits::new(2000, 100, 10), Err(LimitsError::Inverted));
        assert_eq!(InclineLimits::new(1, 0, 5), Err(LimitsError::Inverted));
        assert_eq!(
            LimitsError::Inverted.to_string(),
            "machine reported a range with minimum above maximum"
        );
    }

    #[test]
    fn u16_extremes_do_not_overflow() {
        let bounds = speed_bounds(0, u16::MAX, u16::MAX, u16::MAX);
        assert_eq!(bounds.lowest().centi_kmh(), 0);
        assert_eq!(bounds.highest().centi_kmh(), u16::MAX);
        assert_eq!(resolve(&bounds, u16::MAX), (u16::MAX, None));
        assert_eq!(
            resolve(&bounds, u16::MAX - 1),
            (0, Some(Adjustment::Increment))
        );
        assert_eq!(bounds.at_or_above(1).centi_kmh(), u16::MAX);
        // An increment larger than the range leaves only the minimum.
        let bounds = speed_bounds(100, 2000, u16::MAX, u16::MAX);
        assert_eq!(bounds.highest().centi_kmh(), 100);
        assert_eq!(bounds.at_or_above(101).centi_kmh(), 100);
    }

    #[test]
    fn i16_extremes_do_not_overflow() {
        let bounds = incline_bounds(i16::MIN, i16::MAX, 1, i16::MAX);
        assert_eq!(bounds.lowest().deci_percent(), i16::MIN);
        assert_eq!(bounds.highest().deci_percent(), i16::MAX);
        for value in [i16::MIN, -1, 0, 1, i16::MAX] {
            let resolved = bounds.resolve(Incline::from_deci_percent(value));
            assert_eq!(resolved.target.deci_percent(), value);
            assert_eq!(resolved.adjustment, None);
        }
        let bounds = incline_bounds(i16::MIN, i16::MAX, u16::MAX, i16::MAX);
        assert_eq!(bounds.highest().deci_percent(), i16::MAX);
        assert_eq!(
            bounds
                .resolve(Incline::from_deci_percent(i16::MAX - 1))
                .target
                .deci_percent(),
            i16::MIN
        );
    }

    #[test]
    fn negative_incline_snaps_down_on_the_grid_from_the_minimum() {
        // Grid -3.0, -2.5, ... 15.0 %, cap 10.2 %.
        let bounds = incline_bounds(-30, 150, 5, 102);
        let resolve = |value: i16| {
            let resolved = bounds.resolve(Incline::from_deci_percent(value));
            (resolved.target.deci_percent(), resolved.adjustment)
        };
        assert_eq!(resolve(-30), (-30, None));
        assert_eq!(resolve(-31), (-30, Some(Adjustment::MachineMinimum)));
        assert_eq!(resolve(-22), (-25, Some(Adjustment::Increment)));
        assert_eq!(resolve(-1), (-5, Some(Adjustment::Increment)));
        assert_eq!(resolve(101), (100, Some(Adjustment::Increment)));
        assert_eq!(resolve(103), (100, Some(Adjustment::UserCap)));
        assert_eq!(bounds.highest().incline(), Incline::from_deci_percent(100));
        assert!(bounds.contains(100) && !bounds.contains(101));
    }

    #[test]
    fn limits_from_session_reports() {
        let valid = SpeedRange::new(100, 2000, 10).map(RangeReport::Valid);
        assert_eq!(
            valid.map(|report| SpeedLimits::from_report(&report)),
            Ok(SpeedLimits::new(100, 2000, 10))
        );
        assert_eq!(
            SpeedLimits::from_report(&RangeReport::Absent),
            Err(LimitsError::Absent)
        );
        assert_eq!(
            SpeedLimits::from_report(&RangeReport::Malformed),
            Err(LimitsError::Malformed)
        );
        let zero_increment = RangeReport::Invalid {
            minimum: 100,
            maximum: 2000,
            increment: 0,
        };
        assert_eq!(
            SpeedLimits::from_report(&zero_increment),
            SpeedLimits::new(100, 2000, 0)
        );
        let inverted = RangeReport::Invalid {
            minimum: 50,
            maximum: -10,
            increment: 5,
        };
        assert_eq!(
            InclineLimits::from_report(&inverted),
            Err(LimitsError::Inverted)
        );
        let out_of_unit = RangeReport::Invalid {
            minimum: -1,
            maximum: 70_000,
            increment: 1,
        };
        assert_eq!(
            SpeedLimits::from_report(&out_of_unit),
            Err(LimitsError::Malformed)
        );
        assert_eq!(
            InclineLimits::from_report(&RangeReport::Absent),
            Err(LimitsError::Absent)
        );
    }

    #[test]
    fn level_is_zero_where_the_machine_can_be_set_to_it_and_else_the_value_next_to_it() {
        let level = |min, max, inc, cap| incline_bounds(min, max, inc, cap).level().deci_percent();
        // Zero is the machine minimum.
        assert_eq!(level(0, 150, 5, 100), 0);
        // Zero inside a range with declines.
        assert_eq!(level(-30, 150, 5, 100), 0);
        // The minimum is above zero: the minimum, also one unit above zero.
        assert_eq!(level(10, 150, 5, 100), 10);
        assert_eq!(level(1, 150, 5, 100), 1);
        // The maximum is zero or below: zero, else the highest writable decline.
        assert_eq!(level(-50, 0, 5, 100), 0);
        assert_eq!(level(-50, -10, 5, 100), -10);
        // A cap of zero and a cap below zero bound it from above.
        assert_eq!(level(-30, 150, 5, 0), 0);
        assert_eq!(level(-30, 150, 5, -10), -10);
        // No zero on the grid: the value next to it, the one above when both are as close.
        assert_eq!(level(-30, 150, 20, 150), 10);
        assert_eq!(level(-5, 150, 20, 150), -5);
        assert_eq!(level(-15, 150, 20, 150), 5);
        // A range of one value, and the widest range there is.
        assert_eq!(level(40, 40, 5, 100), 40);
        assert_eq!(level(i16::MIN, i16::MAX, 1, i16::MAX), 0);
        assert_eq!(level(i16::MIN, i16::MAX, u16::MAX, i16::MAX), i16::MAX);
    }
}
