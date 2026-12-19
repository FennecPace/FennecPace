//! Integer unit newtypes for speed, incline, pace and distance.
//!
//! Speed and incline use the FTMS resolutions (0.01 km/h, 0.1 %) so a value read from or written to
//! the machine round-trips without float rounding. Pace and distance use the canonical units of the
//! workout model: whole seconds per kilometre and whole metres.
//!
//! The pure arithmetic between pace and speed and snapping a speed to a grid live here
//! ([`Pace::to_speed`], [`Speed::to_pace`], [`Speed::snap`]); clamping to caps and machine range
//! belongs to [`crate::control::targets`].
// Resolutions per GATT Specification Supplement §3.258 (Treadmill Data), §3.232 and §3.228 (ranges).

use std::fmt;

/// Speed in 0.01 km/h times pace in s/km: `3600 s/h * 100`. Speed = this / pace, pace = this / speed.
pub(crate) const CENTI_KMH_TIMES_SECS_PER_KM: u64 = 360_000;

/// Rounds `numerator / denominator` to the nearest integer, ties away from zero. `denominator`
/// must not be zero; callers guarantee it.
pub(crate) const fn div_round(numerator: u64, denominator: u64) -> u64 {
    // Overflow-free form of (2n + d) / 2d.
    numerator / denominator + ((numerator % denominator) * 2 >= denominator) as u64
}

/// One international mile in millimetres: exactly 1609.344 m.
pub const MILE_MM: u64 = 1_609_344;

/// Millimetres in a kilometre.
const KM_MM: u64 = 1_000_000;

/// One mile in whole metres, for distances kept in metres: 1609 m, rounded from 1609.344 m
/// (0.344 m short).
pub const MILE_M: u32 = 1609;

const _: () = assert!(MILE_M as u64 == div_round(MILE_MM, 1000));

/// `value × 1.609344` (kilometres per mile), rounded to the nearest integer; `None` on
/// overflow. Turns miles into kilometres, mph into km/h, and a value per kilometre (s/km) into
/// the same per mile (s/mi), each in the same decimal scale.
#[must_use]
pub const fn times_km_per_mile(value: u64) -> Option<u64> {
    match value.checked_mul(MILE_MM) {
        Some(mm) => Some(div_round(mm, KM_MM)),
        None => None,
    }
}

/// `value ÷ 1.609344` (kilometres per mile), rounded to the nearest integer; `None` on
/// overflow. Turns kilometres into miles, km/h into mph, and a value per mile (s/mi) into the
/// same per kilometre (s/km), each in the same decimal scale.
#[must_use]
pub const fn div_km_per_mile(value: u64) -> Option<u64> {
    match value.checked_mul(KM_MM) {
        Some(scaled) => Some(div_round(scaled, MILE_MM)),
        None => None,
    }
}

/// Belt speed in units of 0.01 km/h.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Speed(u16);

impl Speed {
    /// Zero speed.
    pub const ZERO: Self = Self(0);

    /// Creates a speed from hundredths of a km/h, so `1250` is 12.50 km/h.
    #[must_use]
    pub const fn from_centi_kmh(centi_kmh: u16) -> Self {
        Self(centi_kmh)
    }

    /// Returns the speed in hundredths of a km/h.
    #[must_use]
    pub const fn centi_kmh(self) -> u16 {
        self.0
    }

    /// Rounds to the nearest multiple of `increment`, ties upwards. An increment of zero means no
    /// grid and returns the speed unchanged. If the nearest multiple does not fit, returns the
    /// largest multiple that does.
    #[must_use]
    pub const fn snap(self, increment: Self) -> Self {
        if increment.0 == 0 {
            return self;
        }
        let inc = increment.0 as u64;
        let snapped = div_round(self.0 as u64, inc) * inc;
        if snapped > u16::MAX as u64 {
            Self(u16::MAX / increment.0 * increment.0)
        } else {
            Self(snapped as u16)
        }
    }

    /// Pace at this speed, rounded to the nearest second per kilometre (ties slower). `None` for
    /// zero speed, and for speeds below 0.06 km/h whose pace does not fit in a [`Pace`].
    #[must_use]
    pub const fn to_pace(self) -> Option<Pace> {
        if self.0 == 0 {
            return None;
        }
        let secs = div_round(CENTI_KMH_TIMES_SECS_PER_KM, self.0 as u64);
        if secs > u16::MAX as u64 {
            None
        } else {
            Some(Pace(secs as u16))
        }
    }
}

impl fmt::Display for Speed {
    /// Formats as `12.50 km/h`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{:02} km/h", self.0 / 100, self.0 % 100)
    }
}

/// Belt incline in units of 0.1 %. Negative values are a decline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Incline(i16);

impl Incline {
    /// Flat belt.
    pub const ZERO: Self = Self(0);

    /// Creates an incline from tenths of a percent, so `15` is 1.5 % and `-5` is -0.5 %.
    #[must_use]
    pub const fn from_deci_percent(deci_percent: i16) -> Self {
        Self(deci_percent)
    }

    /// Returns the incline in tenths of a percent.
    #[must_use]
    pub const fn deci_percent(self) -> i16 {
        self.0
    }
}

impl fmt::Display for Incline {
    /// Formats as `1.5 %` or `-0.5 %`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let abs = self.0.unsigned_abs();
        write!(f, "{sign}{}.{} %", abs / 10, abs % 10)
    }
}

/// Pace in whole seconds per kilometre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pace(u16);

impl Pace {
    /// Creates a pace from seconds per kilometre, so `270` is 4:30 /km.
    #[must_use]
    pub const fn from_secs_per_km(secs_per_km: u16) -> Self {
        Self(secs_per_km)
    }

    /// Returns the pace in seconds per kilometre.
    #[must_use]
    pub const fn secs_per_km(self) -> u16 {
        self.0
    }

    /// Belt speed for this pace on a grid of `increment` (the machine's speed step).
    ///
    /// Rounding rule: the exact speed `3600 / pace` km/h is rounded once, straight to the nearest
    /// multiple of `increment`, ties upwards; there is no intermediate rounding to 0.01 km/h. An
    /// increment of zero is read as 0.01 km/h. Examples on a 0.1 km/h grid: 4:30 → 13.3,
    /// 5:30 → 10.9, 3:35 → 16.7, 6:35 → 9.1 km/h.
    ///
    /// Returns `None` for a zero pace and for paces faster than the largest representable speed
    /// (below 6 s/km); a pace so slow that it rounds to zero returns [`Speed::ZERO`].
    #[must_use]
    pub const fn to_speed(self, increment: Speed) -> Option<Speed> {
        if self.0 == 0 {
            return None;
        }
        let inc = if increment.0 == 0 {
            1
        } else {
            increment.0 as u64
        };
        // Both factors fit in 16 bits, so the product fits in 32.
        let steps = div_round(CENTI_KMH_TIMES_SECS_PER_KM, self.0 as u64 * inc);
        let centi = steps * inc;
        if centi > u16::MAX as u64 {
            None
        } else {
            Some(Speed(centi as u16))
        }
    }
}

impl fmt::Display for Pace {
    /// Formats as `4:30 /km`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{:02} /km", self.0 / 60, self.0 % 60)
    }
}

/// Distance in whole metres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Distance(u32);

impl Distance {
    /// Zero distance.
    pub const ZERO: Self = Self(0);

    /// Creates a distance from metres.
    #[must_use]
    pub const fn from_metres(metres: u32) -> Self {
        Self(metres)
    }

    /// Returns the distance in metres.
    #[must_use]
    pub const fn metres(self) -> u32 {
        self.0
    }
}

impl fmt::Display for Distance {
    /// Formats as `800 m`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} m", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mile_conversions_round_to_the_nearest_and_refuse_overflow() {
        // 10.00 mph = 16.09344 km/h, kept as 1609 (0.01 km/h).
        assert_eq!(times_km_per_mile(1000), Some(1609));
        // 16.09 km/h = 9.9978 mph, shown as 10.00.
        assert_eq!(div_km_per_mile(1609), Some(1000));
        // 330 s/km = 531.08 s/mi.
        assert_eq!(times_km_per_mile(330), Some(531));
        // Zero, and the largest value that does not overflow, then one past it.
        assert_eq!(div_km_per_mile(0), Some(0));
        assert_eq!(times_km_per_mile(0), Some(0));
        assert_eq!(
            times_km_per_mile(u64::MAX / MILE_MM),
            Some(div_round((u64::MAX / MILE_MM) * MILE_MM, KM_MM))
        );
        assert_eq!(times_km_per_mile(u64::MAX / MILE_MM + 1), None);
        assert_eq!(div_km_per_mile(u64::MAX / KM_MM + 1), None);
    }

    #[test]
    fn a_mile_in_whole_metres_is_1609() {
        assert_eq!(MILE_MM, 1_609_344);
        assert_eq!(MILE_M, 1609);
    }

    #[test]
    fn speed_round_trips_and_displays() {
        let speed = Speed::from_centi_kmh(1670);
        assert_eq!(speed.centi_kmh(), 1670);
        assert_eq!(speed.to_string(), "16.70 km/h");
        assert_eq!(Speed::from_centi_kmh(5).to_string(), "0.05 km/h");
        assert_eq!(Speed::ZERO.to_string(), "0.00 km/h");
    }

    #[test]
    fn speed_orders_by_value() {
        assert!(Speed::from_centi_kmh(910) < Speed::from_centi_kmh(1670));
    }

    #[test]
    fn incline_round_trips_and_displays() {
        assert_eq!(Incline::from_deci_percent(-5).deci_percent(), -5);
        assert_eq!(Incline::from_deci_percent(15).to_string(), "1.5 %");
        assert_eq!(Incline::from_deci_percent(-5).to_string(), "-0.5 %");
        assert_eq!(Incline::from_deci_percent(-30).to_string(), "-3.0 %");
        assert_eq!(Incline::ZERO.to_string(), "0.0 %");
        assert_eq!(
            Incline::from_deci_percent(i16::MIN).to_string(),
            "-3276.8 %"
        );
    }

    #[test]
    fn pace_round_trips_and_displays() {
        let pace = Pace::from_secs_per_km(215);
        assert_eq!(pace.secs_per_km(), 215);
        assert_eq!(pace.to_string(), "3:35 /km");
        assert_eq!(Pace::from_secs_per_km(395).to_string(), "6:35 /km");
    }

    #[test]
    fn distance_round_trips_and_displays() {
        assert_eq!(Distance::from_metres(800).metres(), 800);
        assert_eq!(Distance::from_metres(800).to_string(), "800 m");
    }

    #[test]
    fn extreme_values_round_trip_and_display_without_overflow() {
        assert_eq!(Speed::from_centi_kmh(u16::MAX).centi_kmh(), u16::MAX);
        assert_eq!(Speed::from_centi_kmh(u16::MAX).to_string(), "655.35 km/h");
        assert_eq!(Incline::from_deci_percent(i16::MAX).to_string(), "3276.7 %");
        assert_eq!(
            Incline::from_deci_percent(i16::MIN).deci_percent(),
            i16::MIN
        );
        assert_eq!(Incline::from_deci_percent(-1).to_string(), "-0.1 %");
        assert_eq!(Pace::from_secs_per_km(0).to_string(), "0:00 /km");
        assert_eq!(Pace::from_secs_per_km(59).to_string(), "0:59 /km");
        assert_eq!(Pace::from_secs_per_km(60).to_string(), "1:00 /km");
        assert_eq!(Pace::from_secs_per_km(u16::MAX).to_string(), "1092:15 /km");
        assert_eq!(Distance::ZERO.to_string(), "0 m");
        assert_eq!(Distance::from_metres(u32::MAX).metres(), u32::MAX);
        assert_eq!(Distance::from_metres(u32::MAX).to_string(), "4294967295 m");
    }

    const GRID: Speed = Speed::from_centi_kmh(10);

    fn kmh(pace_secs: u16) -> Option<u16> {
        Pace::from_secs_per_km(pace_secs)
            .to_speed(GRID)
            .map(Speed::centi_kmh)
    }

    #[test]
    fn pace_to_speed_matches_the_plan_examples_on_a_tenth_grid() {
        assert_eq!(kmh(270), Some(1330)); // 4:30
        assert_eq!(kmh(330), Some(1090)); // 5:30
        assert_eq!(kmh(215), Some(1670)); // 3:35
        assert_eq!(kmh(395), Some(910)); // 6:35
    }

    #[test]
    fn pace_to_speed_rounds_a_tie_upwards() {
        // 3600 / 288 = 12.5 km/h exactly: a tie on a 1 km/h grid.
        let pace = Pace::from_secs_per_km(288);
        assert_eq!(
            pace.to_speed(Speed::from_centi_kmh(100)),
            Some(Speed::from_centi_kmh(1300))
        );
    }

    #[test]
    fn pace_zero_has_no_speed() {
        assert_eq!(kmh(0), None);
    }

    #[test]
    fn pace_faster_than_the_largest_speed_has_no_speed() {
        assert_eq!(
            Pace::from_secs_per_km(5).to_speed(Speed::from_centi_kmh(1)),
            None
        );
        assert_eq!(
            Pace::from_secs_per_km(6).to_speed(Speed::from_centi_kmh(1)),
            Some(Speed::from_centi_kmh(60_000))
        );
    }

    #[test]
    fn pace_max_gives_the_smallest_grid_speed() {
        assert_eq!(kmh(u16::MAX), Some(10));
        assert_eq!(
            Pace::from_secs_per_km(u16::MAX).to_speed(Speed::from_centi_kmh(100)),
            Some(Speed::ZERO)
        );
    }

    #[test]
    fn pace_to_speed_with_increment_zero_uses_hundredths() {
        let pace = Pace::from_secs_per_km(270);
        assert_eq!(
            pace.to_speed(Speed::ZERO),
            Some(Speed::from_centi_kmh(1333))
        );
    }

    #[test]
    fn speed_to_pace_rounds_to_the_nearest_second() {
        // The belt pace the builder shows for 4:30 /km on a 0.1 grid: 13.3 km/h, so 4:31 /km.
        assert_eq!(
            Speed::from_centi_kmh(1330).to_pace(),
            Some(Pace::from_secs_per_km(271))
        );
        assert_eq!(
            Speed::from_centi_kmh(1670).to_pace(),
            Some(Pace::from_secs_per_km(216))
        );
    }

    #[test]
    fn speed_zero_has_no_pace() {
        assert_eq!(Speed::ZERO.to_pace(), None);
    }

    #[test]
    fn speed_too_slow_for_a_pace_has_none() {
        assert_eq!(Speed::from_centi_kmh(5).to_pace(), None);
        assert_eq!(
            Speed::from_centi_kmh(6).to_pace(),
            Some(Pace::from_secs_per_km(60_000))
        );
    }

    #[test]
    fn speed_max_has_a_pace() {
        assert_eq!(
            Speed::from_centi_kmh(u16::MAX).to_pace(),
            Some(Pace::from_secs_per_km(5))
        );
    }

    #[test]
    fn snap_rounds_to_the_nearest_multiple_ties_up() {
        assert_eq!(
            Speed::from_centi_kmh(1334).snap(GRID),
            Speed::from_centi_kmh(1330)
        );
        assert_eq!(
            Speed::from_centi_kmh(1335).snap(GRID),
            Speed::from_centi_kmh(1340)
        );
        assert_eq!(Speed::ZERO.snap(GRID), Speed::ZERO);
    }

    #[test]
    fn snap_with_increment_zero_is_unchanged() {
        assert_eq!(
            Speed::from_centi_kmh(1337).snap(Speed::ZERO),
            Speed::from_centi_kmh(1337)
        );
    }

    #[test]
    fn snap_near_max_stays_on_the_grid_and_in_range() {
        // 655.35 rounds to 655.4, which does not fit: the largest fitting multiple is 655.3.
        assert_eq!(
            Speed::from_centi_kmh(u16::MAX).snap(GRID),
            Speed::from_centi_kmh(65_530)
        );
        assert_eq!(
            Speed::from_centi_kmh(u16::MAX).snap(Speed::from_centi_kmh(u16::MAX)),
            Speed::from_centi_kmh(u16::MAX)
        );
    }

    #[test]
    fn units_order_at_the_extremes() {
        assert!(Speed::ZERO < Speed::from_centi_kmh(1));
        assert!(Speed::from_centi_kmh(u16::MAX - 1) < Speed::from_centi_kmh(u16::MAX));
        assert!(Incline::from_deci_percent(i16::MIN) < Incline::from_deci_percent(-1));
        assert!(Incline::from_deci_percent(-1) < Incline::ZERO);
        assert!(Incline::ZERO < Incline::from_deci_percent(i16::MAX));
        assert!(Distance::ZERO < Distance::from_metres(u32::MAX));
    }
}
