//! A number typed into a stepper (the kit's `Stepper`: a value between − and +, which turns
//! into a text field when clicked).
//!
//! A typed value goes the way of the stepper's buttons: [`Typed::on_grid`] puts it on the same
//! step grid and into the same range, and the caller hands the result to the handler the
//! buttons use. The rules, the same for every stepper:
//!
//! - `.` and `,` both count as the decimal point; a leading `-` or `−` makes it negative.
//! - Text after the number that holds no digit (a unit such as "km/h", "%", "bpm") is ignored;
//!   the number is read in the unit shown. Only a speed typed with "km/h", "kmh" or "mph" is
//!   read in that unit (the caller picks the [`Scale`]).
//! - Empty text, no digits, or digits after the unit ("1.2.3", "12a3"): not a number, the old
//!   value stays.
//! - Between two steps: the nearest step; exactly half way: away from zero.
//! - Below the lowest or above the highest value: that limit. A very long number counts as very
//!   large (the highest value); decimals past the ninth are dropped (they cannot move a value
//!   across half a step of any stepper).

use super::quick::QuickAxis;
use super::types::Units;

/// Which stepper a typed value is for. Every one has a button path in the model; the typed
/// value is handed to it (see `App::type_value`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The speed cap, shown in the display unit.
    CapSpeed,
    /// The incline cap, %.
    CapIncline,
    /// How far one press moves the incline, %.
    InclineStep,
    /// The real incline of the connected treadmill at 0 %, %.
    InclineOffset,
    /// The custom ramp rate, display unit per second.
    RampRate,
    /// The speed the gentle stop slows to, in the display unit.
    GentleStopSpeed,
    /// The custom auto lap distance, metres.
    CustomLap,
    /// The maximum heart rate, bpm.
    HrMax,
    /// The upper boundary of heart-rate zone `number` (1 to 4), bpm.
    HrZoneUpper(i32),
    /// The selected button of a quick button list (speed in the display unit, incline %).
    Quick(QuickAxis),
}

/// Most decimals kept of a typed number.
const MAX_DECIMALS: u32 = 9;
/// Most whole digits kept; a longer whole part counts as `10^MAX_WHOLE_DIGITS`, far beyond
/// every range.
const MAX_WHOLE_DIGITS: usize = 18;

/// A typed number, exactly as typed: `mantissa / 10^decimals`, negated if `negative`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Typed {
    negative: bool,
    mantissa: i128,
    decimals: u32,
}

/// Stored units per shown unit, as the fraction `num / den` (km/h to 0.01 km/h: 100 / 1; mph
/// to 0.01 km/h: 160.9344 = 1_609_344 / 10_000).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scale {
    num: i128,
    den: i128,
}

impl Scale {
    /// The value is stored as shown (bpm, rounds).
    pub const ONE: Self = Self { num: 1, den: 1 };
    /// Shown in whole units, stored in tenths (incline: % to 0.1 %).
    pub const TENTHS: Self = Self { num: 10, den: 1 };

    /// A speed (or a speed per second) shown in km/h or mph, stored in 0.01 km/h.
    #[must_use]
    pub const fn speed(units: Units) -> Self {
        match units {
            Units::Metric => Self { num: 100, den: 1 },
            // 1 mph = 1.609344 km/h = 160.9344 hundredths of a km/h.
            Units::Imperial => Self {
                num: 1_609_344,
                den: 10_000,
            },
        }
    }
}

impl Typed {
    /// Reads typed text; `None` when it holds no number (see the module rules).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (negative, rest) = match text.strip_prefix(['-', '−']) {
            Some(rest) => (true, rest.trim_start()),
            None => (false, text.strip_prefix('+').unwrap_or(text).trim_start()),
        };
        let end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
            .unwrap_or(rest.len());
        let (number, unit) = rest.split_at(end);
        if unit.chars().any(|c| c.is_ascii_digit()) {
            return None;
        }
        let (whole, frac) = match number.split_once(['.', ',']) {
            Some((whole, frac)) => (whole, frac),
            None => (number, ""),
        };
        if frac.contains(['.', ',']) || (whole.is_empty() && frac.is_empty()) {
            return None;
        }
        let whole = whole.trim_start_matches('0');
        let frac = frac
            .get(..frac.len().min(MAX_DECIMALS as usize))
            .unwrap_or(frac);
        let decimals = u32::try_from(frac.len()).ok()?;
        let digits = |s: &str| {
            s.bytes()
                .fold(0i128, |acc, b| acc * 10 + i128::from(b - b'0'))
        };
        let whole = if whole.len() > MAX_WHOLE_DIGITS {
            10i128.pow(MAX_WHOLE_DIGITS as u32)
        } else {
            digits(whole)
        };
        let mantissa = whole * 10i128.pow(decimals) + digits(frac);
        Some(Self {
            negative,
            mantissa,
            decimals,
        })
    }

    /// The value in stored units (`scale` per shown unit), rounded to the nearest multiple of
    /// `step` (half way: away from zero), then clamped into `low..=high`.
    #[must_use]
    pub fn on_grid(self, scale: Scale, step: i32, low: i32, high: i32) -> i32 {
        let step = i128::from(step.max(1));
        // value / step = mantissa * num / (10^decimals * den * step); at most about
        // 1e27 * 1.6e6 = 1.6e33 on top, far inside i128.
        let top = self.mantissa * scale.num;
        let bottom = 10i128.pow(self.decimals) * scale.den * step;
        let steps = (2 * top + bottom) / (2 * bottom);
        let signed = if self.negative { -steps } else { steps };
        let value = (signed * step).clamp(i128::from(low), i128::from(high.max(low)));
        i32::try_from(value).unwrap_or(low)
    }
}

/// Typed text for a stepper: on the grid and in range, or `None` for no number.
#[must_use]
pub fn stepper_value(text: &str, scale: Scale, step: i32, low: i32, high: i32) -> Option<i32> {
    Typed::parse(text).map(|t| t.on_grid(scale, step, low, high))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A speed cap: km/h, 0.5 km/h steps, 1.0 to 25.0 km/h.
    fn cap(text: &str) -> Option<i32> {
        stepper_value(text, Scale::speed(Units::Metric), 50, 100, 2500)
    }

    /// An incline: %, 0.5 % steps, -5.0 to 20.0 %.
    fn incline(text: &str) -> Option<i32> {
        stepper_value(text, Scale::TENTHS, 5, -50, 200)
    }

    #[test]
    fn a_number_in_range_on_the_grid_is_taken_as_typed() {
        assert_eq!(cap("12"), Some(1200));
        assert_eq!(cap("+12"), Some(1200));
        assert_eq!(cap("  012.50  "), Some(1250));
    }

    #[test]
    fn the_lowest_value_is_taken() {
        assert_eq!(cap("1.0"), Some(100));
    }

    #[test]
    fn the_highest_value_is_taken() {
        assert_eq!(cap("25"), Some(2500));
    }

    #[test]
    fn one_step_below_the_lowest_clamps_to_it() {
        assert_eq!(cap("0.5"), Some(100));
    }

    #[test]
    fn one_step_above_the_highest_clamps_to_it() {
        assert_eq!(cap("25.5"), Some(2500));
    }

    #[test]
    fn zero_outside_the_range_clamps_to_the_lowest() {
        assert_eq!(cap("0"), Some(100));
    }

    #[test]
    fn zero_inside_the_range_is_zero() {
        assert_eq!(incline("0"), Some(0));
        assert_eq!(incline("-0"), Some(0));
    }

    #[test]
    fn empty_text_is_no_number() {
        assert_eq!(cap(""), None);
        assert_eq!(cap("   "), None);
    }

    #[test]
    fn garbage_is_no_number() {
        assert_eq!(cap("abc"), None);
        assert_eq!(cap("."), None);
        assert_eq!(cap("-"), None);
        assert_eq!(cap("1.2.3"), None);
        assert_eq!(cap("12a3"), None);
        assert_eq!(cap("12 5"), None);
        assert_eq!(cap("1e3"), None);
        assert_eq!(cap("km/h 12"), None);
    }

    #[test]
    fn a_decimal_point_is_read() {
        assert_eq!(cap("12.5"), Some(1250));
        assert_eq!(cap(".5"), Some(100));
    }

    #[test]
    fn a_decimal_comma_is_read_as_the_point() {
        assert_eq!(cap("12,5"), Some(1250));
        assert_eq!(cap("12,"), Some(1200));
    }

    #[test]
    fn between_steps_rounds_to_the_nearest() {
        assert_eq!(cap("12.2"), Some(1200));
        assert_eq!(cap("12.3"), Some(1250));
        assert_eq!(cap("12.249999999"), Some(1200));
    }

    #[test]
    fn half_way_rounds_away_from_zero() {
        assert_eq!(cap("12.25"), Some(1250));
        assert_eq!(incline("-0.25"), Some(-5));
    }

    #[test]
    fn a_typed_unit_is_ignored() {
        assert_eq!(cap("12.5 km/h"), Some(1250));
        assert_eq!(cap("12.5km/h"), Some(1250));
        assert_eq!(stepper_value("175 bpm", Scale::ONE, 1, 100, 230), Some(175));
        assert_eq!(stepper_value("4.5%", Scale::TENTHS, 5, 0, 400), Some(45));
        assert_eq!(stepper_value("6 ×", Scale::ONE, 1, 1, 65535), Some(6));
    }

    #[test]
    fn an_overlong_whole_number_counts_as_the_highest() {
        assert_eq!(cap(&"9".repeat(5000)), Some(2500));
    }

    #[test]
    fn an_overlong_negative_number_counts_as_the_lowest() {
        assert_eq!(cap(&format!("-{}", "9".repeat(5000))), Some(100));
    }

    #[test]
    fn overlong_decimals_and_leading_zeros_are_harmless() {
        assert_eq!(cap(&format!("12.{}", "4".repeat(5000))), Some(1250));
        assert_eq!(cap(&format!("{}12", "0".repeat(5000))), Some(1200));
    }

    #[test]
    fn the_largest_whole_number_kept_does_not_overflow_in_any_unit() {
        let max = "9".repeat(MAX_WHOLE_DIGITS);
        let decimals = format!("{max}.{}", "9".repeat(MAX_DECIMALS as usize));
        for scale in [Scale::ONE, Scale::TENTHS, Scale::speed(Units::Imperial)] {
            assert_eq!(
                stepper_value(&decimals, scale, 1, i32::MIN, i32::MAX),
                Some(i32::MAX)
            );
            assert_eq!(
                stepper_value(&format!("-{decimals}"), scale, 1, i32::MIN, i32::MAX),
                Some(i32::MIN)
            );
        }
    }

    #[test]
    fn negative_where_the_range_has_none_clamps_to_the_lowest() {
        assert_eq!(cap("-12"), Some(100));
        assert_eq!(stepper_value("-1", Scale::TENTHS, 5, 0, 400), Some(0));
    }

    #[test]
    fn a_negative_value_is_read_with_either_minus() {
        assert_eq!(incline("-2.5"), Some(-25));
        assert_eq!(incline("−2.5"), Some(-25));
        assert_eq!(incline("- 2.5 %"), Some(-25));
    }

    #[test]
    fn one_step_below_a_negative_lowest_clamps_to_it() {
        assert_eq!(incline("-5.5"), Some(-50));
    }

    #[test]
    fn mph_is_converted_before_the_grid() {
        // 7.5 mph = 12.07 km/h, nearest 0.5 km/h step 12.0.
        assert_eq!(
            stepper_value("7.5", Scale::speed(Units::Imperial), 50, 100, 2500),
            Some(1200)
        );
        // 1.0 mph/s = 1.609 km/h/s, nearest 0.1 km/h/s step 1.6.
        assert_eq!(
            stepper_value("1", Scale::speed(Units::Imperial), 10, 10, 300),
            Some(160)
        );
    }
}
