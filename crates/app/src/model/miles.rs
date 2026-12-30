//! Speeds for a treadmill that counts in miles per hour.
//!
//! Such a machine shows and steps its speed in tenths of a mile per hour, about 0.16 km/h, and
//! cannot be switched by the app. A step of 0.1 km/h is smaller than that: some presses on + and
//! − would change nothing on its console. Every speed the user asks for therefore lands on a
//! tenth of a mile per hour, whatever unit the app displays. The values here are only requests:
//! the belt controller clamps them like any other.
//!
//! The other way round, an app that displays miles on a machine that counts in kilometres, a
//! press goes to the next tenth on the app's display, as near as the machine's steps allow
//! ([`stepped_on_display`]).

use fennecpace_ftms::codec::range::SpeedRange;

/// The speed step such a machine reports, 0.01 km/h: 0.1 mph (0.1609 km/h), cut to the field's
/// resolution.
const REPORTED_STEP: u16 = 16;

/// One tenth of a mile per hour in 0.000 01 of the stored unit (0.01 km/h).
const TENTH: i64 = 1_609_344;
const SCALE: i64 = 100_000;

/// The step of + and − in the stored unit, as the screen sends it: 0.1 of the display.
const PRESS: i64 = super::SPEED_PRESS as i64;

/// Whether the machine counts in miles per hour, by the step it reports.
pub fn counts_in_miles(range: &SpeedRange) -> bool {
    is_tenth_of_a_mile(range.increment())
}

/// Whether a reported speed step (0.01 km/h) is 0.1 mph.
pub const fn is_tenth_of_a_mile(step: u16) -> bool {
    step == REPORTED_STEP
}

/// `tenths` of a mile per hour as a speed to send. Rounded up: a console that cuts its figure
/// off instead of rounding it would show a value just below as the tenth before.
fn speed(tenths: i64) -> i64 {
    (tenths.max(0).saturating_mul(TENTH) + SCALE - 1) / SCALE
}

/// The tenth such a console shows for a speed. The machine reports its own tenths rounded down
/// (8.3 mph as 13.35 km/h), hence the 0.01 km/h on top.
fn shown(centi_kmh: i64) -> i64 {
    (centi_kmh.max(0) + 1) * SCALE / TENTH
}

/// The speed after a press on + or − (`delta`, 0.01 km/h, 10 per press): as many tenths of a
/// mile per hour away from the one on the console.
pub fn stepped(base: u16, delta: i32) -> i64 {
    speed(shown(i64::from(base)).saturating_add(presses(delta)))
}

/// How many presses `delta` stands for: a part of one counts as one.
fn presses(delta: i32) -> i64 {
    let delta = i64::from(delta);
    match delta / PRESS {
        0 => delta.signum(),
        whole => whole,
    }
}

/// The speed after a press on + or − (`delta` as for [`stepped`]) while the app displays miles and
/// the machine counts in steps of `increment` (0.01 km/h): the step nearest to the next tenth of
/// a mile per hour on the app's display, and at least one step away.
pub fn stepped_on_display(base: u16, delta: i32, increment: u16) -> i64 {
    let base = i64::from(base);
    let presses = presses(delta);
    if presses == 0 {
        return base;
    }
    let step = i64::from(increment).max(PRESS);
    // Rounded to the nearest, as the app's display is.
    let displayed = (base * SCALE + TENTH / 2) / TENTH;
    let wanted = displayed.saturating_add(presses).max(0) * TENTH / SCALE;
    let near = (wanted + step / 2) / step * step;
    if presses > 0 {
        near.max(base + step)
    } else {
        near.min(base - step).max(0)
    }
}

/// The tenth of a mile per hour nearest to a speed asked for, or the one below if only the
/// nearest is above `ceiling`. A speed above `ceiling` is left alone: the belt controller limits
/// it and says so.
pub fn nearest(centi_kmh: i32, ceiling: u16) -> i64 {
    let (asked, ceiling) = (i64::from(centi_kmh), i64::from(ceiling));
    if asked <= 0 || asked > ceiling {
        return asked;
    }
    let tenths = (asked * SCALE + TENTH / 2) / TENTH;
    let near = speed(tenths);
    if near > ceiling {
        speed(tenths - 1)
    } else {
        near
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_reported_step_tells_the_machine_apart() {
        let range = |step| SpeedRange::new(80, 1932, step).unwrap();
        assert!(counts_in_miles(&range(16)));
        for metric in [1, 10, 15, 17, 20, 50] {
            assert!(!counts_in_miles(&range(metric)), "{metric}");
        }
    }

    #[test]
    fn every_press_moves_the_console_by_one_tenth() {
        for tenths in 5..120 {
            let from = speed(tenths);
            assert_eq!(shown(from), tenths);
            let from = u16::try_from(from).unwrap();
            assert_eq!(shown(stepped(from, 10)), tenths + 1);
            assert_eq!(shown(stepped(from, -10)), tenths - 1);
        }
        // The highest tenth fits a machine that reports 19.32 km/h as its maximum.
        assert_eq!(speed(120), 1932);
    }

    #[test]
    fn a_press_starts_from_the_tenth_on_the_console() {
        // 13.20 and 13.30 km/h are both 8.2 mph there: both go to 8.3.
        assert_eq!(stepped(1320, 10), 1336);
        assert_eq!(stepped(1330, 10), 1336);
        // 8.3 set on the console, reported as 13.35: up is 8.4, down is 8.2.
        assert_eq!(stepped(1335, 10), 1352);
        assert_eq!(stepped(1335, -10), 1320);
    }

    #[test]
    fn steps_hold_at_zero_and_count_whole_presses() {
        assert_eq!(stepped(0, -10), 0);
        assert_eq!(stepped(0, i32::MIN), 0);
        assert_eq!(stepped(1336, 0), 1336);
        assert_eq!(stepped(1336, 1), 1352);
        assert_eq!(stepped(1336, 50), speed(88));
        assert!(stepped(u16::MAX, i32::MAX) > i64::from(u16::MAX));
    }

    #[test]
    fn every_press_moves_the_display_in_miles_by_one_tenth() {
        let displayed = |centi: i64| (centi * SCALE + TENTH / 2) / TENTH;
        for base in (50..2000).step_by(10) {
            let from = i64::from(base);
            for (delta, tenth) in [(10, 1), (-10, -1)] {
                let to = stepped_on_display(base, delta, 10);
                assert_eq!(displayed(to), displayed(from) + tenth, "{base} {delta}");
                assert_eq!(to % 10, 0, "on the machine's grid");
                assert!((10..=20).contains(&(to - from).abs()), "{base} {delta}");
            }
        }
    }

    #[test]
    fn a_press_on_a_coarse_machine_is_one_step_and_holds_at_zero() {
        assert_eq!(stepped_on_display(1000, 10, 50), 1050);
        assert_eq!(stepped_on_display(1000, -10, 50), 950);
        assert_eq!(stepped_on_display(1000, 0, 10), 1000);
        // No usable increment: 0.1 km/h.
        assert_eq!(stepped_on_display(1000, 10, 0), 1010);
        assert_eq!(stepped_on_display(0, -10, 10), 0);
        assert_eq!(stepped_on_display(0, i32::MIN, 10), 0);
        assert!(stepped_on_display(u16::MAX, i32::MAX, 10) > i64::from(u16::MAX));
    }

    #[test]
    fn an_absolute_speed_goes_to_the_nearest_tenth_within_the_limit() {
        assert_eq!(nearest(1000, 2000), 998); // 6.2 mph
        assert_eq!(nearest(1600, 2000), 1594); // 9.9 mph
        // 12.0 km/h is nearest to 7.5 mph, 12.08 km/h: above a limit of 12.0, so 7.4.
        assert_eq!(nearest(1200, 2000), 1208);
        assert_eq!(nearest(1200, 1208), 1208);
        assert_eq!(nearest(1200, 1207), 1191);
        assert_eq!(nearest(1200, 1200), 1191);
        // Above the limit and at or below zero: as asked.
        assert_eq!(nearest(1201, 1200), 1201);
        assert_eq!(nearest(0, 1200), 0);
        assert_eq!(nearest(-5, 1200), -5);
    }
}
