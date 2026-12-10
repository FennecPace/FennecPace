//! Closed-form motion of a value that moves towards a target at a fixed rate.
//!
//! Values are held in *fine* units: the FTMS unit (0.01 km/h or 0.1 %) times 10⁹, so a rate in
//! FTMS units per second is the same number in fine units per nanosecond and every step is exact
//! integer arithmetic. One call covers any span of time in O(1), which is what lets
//! [`crate::SimulatedTreadmill::advance`] take `Duration::MAX` without looping per second.
//!
//! All arithmetic saturates at the `i128` limits; with FTMS-sized values that only happens for
//! spans of millions of years, and then the distance only stops growing.

/// Fine units per FTMS unit, and nanoseconds per second.
pub(crate) const SCALE: i128 = 1_000_000_000;

/// Doubled area under a belt speed curve that equals one metre: 1 m = 360 (0.01 km/h)·s, times
/// [`SCALE`] for fine speed, times [`SCALE`] for nanoseconds, times 2.
pub(crate) const METRE_AREA2: i128 = 2 * 360 * SCALE * SCALE;

/// Moves `from` towards `to` at `rate` fine units per nanosecond for `dt` nanoseconds.
///
/// Returns the new value and twice the integral of the value over the span, in fine units times
/// nanoseconds. `rate == 0` jumps to `to` at once. A negative `dt` is treated as zero.
pub(crate) fn ramp(from: i128, to: i128, rate: u16, dt: i128) -> (i128, i128) {
    let dt = dt.max(0);
    if from == to || rate == 0 {
        return (to, to.saturating_mul(dt).saturating_mul(2));
    }
    let rate = i128::from(rate);
    let gap = to.saturating_sub(from).saturating_abs();
    // Time to reach the target, rounded up so the value never overshoots.
    let reach = gap.saturating_add(rate - 1) / rate;
    if dt >= reach {
        let ramp_area = from.saturating_add(to).saturating_mul(reach);
        let rest = to.saturating_mul(2).saturating_mul(dt - reach);
        (to, ramp_area.saturating_add(rest))
    } else {
        let step = rate.saturating_mul(dt);
        let value = if to > from {
            from.saturating_add(step)
        } else {
            from.saturating_sub(step)
        };
        (value, from.saturating_add(value).saturating_mul(dt))
    }
}

/// Converts a fine value back to whole FTMS units, rounding towards zero.
pub(crate) fn coarse(fine: i128) -> i128 {
    fine / SCALE
}

/// Converts whole FTMS units to fine units.
pub(crate) fn fine(coarse: i128) -> i128 {
    coarse.saturating_mul(SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: i128 = SCALE;

    #[test]
    fn reaches_target_after_gap_over_rate() {
        // 9.00 to 17.00 km/h at 1.00 km/h per second: 8 s.
        let (at_4s, _) = ramp(fine(900), fine(1700), 100, 4 * SECOND);
        assert_eq!(coarse(at_4s), 1300);
        let (at_8s, _) = ramp(fine(900), fine(1700), 100, 8 * SECOND);
        assert_eq!(at_8s, fine(1700));
        let (at_7s, _) = ramp(fine(900), fine(1700), 100, 7 * SECOND);
        assert_eq!(coarse(at_7s), 1600);
    }

    #[test]
    fn ramps_down_without_overshoot() {
        let (value, _) = ramp(fine(1700), fine(900), 150, 100 * SECOND);
        assert_eq!(value, fine(900));
    }

    #[test]
    fn constant_speed_area_is_one_kilometre() {
        // 10.00 km/h for 360 s is exactly 1000 m.
        let (_, area2) = ramp(fine(1000), fine(1000), 100, 360 * SECOND);
        assert_eq!(area2 / METRE_AREA2, 1000);
    }

    #[test]
    fn ramp_area_is_the_trapezoid() {
        // 0 to 36.00 km/h in 10 s at 3.60 km/h per s: average 18 km/h for 10 s = 50 m.
        let (_, area2) = ramp(0, fine(3600), 360, 10 * SECOND);
        assert_eq!(area2 / METRE_AREA2, 50);
    }

    #[test]
    fn zero_rate_jumps_and_zero_time_does_nothing() {
        assert_eq!(ramp(0, fine(2000), 0, 0), (fine(2000), 0));
        assert_eq!(ramp(fine(5), fine(9), 100, 0), (fine(5), 0));
        assert_eq!(ramp(fine(5), fine(9), 100, -1), (fine(5), 0));
    }

    #[test]
    fn extreme_rate_reaches_twenty_kmh_in_31_ms() {
        let (at_30ms, _) = ramp(0, fine(2000), u16::MAX, SECOND / 1000 * 30);
        assert!(at_30ms < fine(2000));
        let (at_31ms, _) = ramp(0, fine(2000), u16::MAX, SECOND / 1000 * 31);
        assert_eq!(at_31ms, fine(2000));
    }

    #[test]
    fn huge_span_saturates_instead_of_overflowing() {
        let (value, area2) = ramp(0, fine(i128::from(u16::MAX)), 1, i128::MAX);
        assert_eq!(value, fine(i128::from(u16::MAX)));
        assert_eq!(area2, i128::MAX);
    }
}
