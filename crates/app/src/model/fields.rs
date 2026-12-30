//! Text of the workout editor's fields: formatted in the display units, parsed back from what the
//! user typed.
//!
//! Every parser trims its input and returns a short message naming the field when it refuses
//! the text. Distances are always metric (as `Format.length` in `ui/format.slint`); paces and
//! speeds follow [`Units`]. Imperial values are converted with 1 mi = 1609.344 m
//! ([`fennecpace_core::units::MILE_MM`]) and rounded once to the stored unit (whole s/km,
//! 0.01 km/h).

use std::time::Duration;

use fennecpace_core::units::{Distance, Incline, Pace, Speed, div_km_per_mile, times_km_per_mile};

use super::types::Units;

/// Longest step time the editor accepts.
pub const MAX_STEP_TIME: Duration = Duration::from_secs(24 * 3600);
/// Longest step distance the editor accepts, metres.
pub const MAX_STEP_DISTANCE_M: u32 = 1_000_000;
/// Longest note, characters; longer notes are cut.
pub const MAX_NOTE_CHARS: usize = 120;
/// Longest workout name, characters; longer names are cut.
pub const MAX_NAME_CHARS: usize = 60;

/// `value` with `scale` implied decimals, trailing zeros and a bare point dropped: `1250, 2`
/// gives "12.5".
pub(super) fn fixed(value: u64, scale: u32) -> String {
    let unit = 10u64.pow(scale);
    let whole = value / unit;
    let mut frac = value % unit;
    if frac == 0 {
        return whole.to_string();
    }
    let mut digits = scale;
    while frac.is_multiple_of(10) {
        frac /= 10;
        digits -= 1;
    }
    let width = usize::try_from(digits).unwrap_or(0);
    format!("{whole}.{frac:0width$}")
}

/// The first `max` characters of `text` (on a character boundary).
#[must_use]
pub fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Text from a file made safe to store: control characters become spaces, cut to `max`
/// characters.
#[must_use]
pub fn clean(text: &str, max: usize) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cut(text.trim(), max).trim_end().to_owned()
}

// --- formatting ---------------------------------------------------------------------------------

/// "5:00" below an hour, "1:05:00" from an hour on. Sub-second parts are dropped.
#[must_use]
pub fn time_text(time: Duration) -> String {
    let secs = time.as_secs();
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

/// "400 m" below 1000 m, else "1 km", "1.5 km".
#[must_use]
pub fn distance_text(distance: Distance) -> String {
    let m = distance.metres();
    if m < 1000 {
        format!("{m} m")
    } else {
        format!("{} km", fixed(u64::from(m), 3))
    }
}

/// Pace "m:ss" or whole minutes, per km (metric) or per mile (imperial).
#[must_use]
pub fn pace_text(pace: Pace, units: Units) -> String {
    let per_km = u64::from(pace.secs_per_km());
    let secs = match units {
        Units::Metric => per_km,
        // A u16 pace never overflows.
        Units::Imperial => times_km_per_mile(per_km).unwrap_or(u64::MAX),
    };
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Speed in hundredths of the display unit (km/h or mph), rounded.
fn display_centi(speed: Speed, units: Units) -> u64 {
    let centi = u64::from(speed.centi_kmh());
    match units {
        Units::Metric => centi,
        // A u16 speed never overflows.
        Units::Imperial => div_km_per_mile(centi).unwrap_or(u64::MAX),
    }
}

/// Speed "12.5" in km/h (metric) or mph (imperial), trailing zeros dropped.
#[must_use]
pub fn speed_text(speed: Speed, units: Units) -> String {
    fixed(display_centi(speed, units), 2)
}

/// Incline "2.5", "-1", "" for keep.
#[must_use]
pub fn incline_text(incline: Option<Incline>) -> String {
    incline.map_or_else(String::new, |i| {
        let deci = i.deci_percent();
        let sign = if deci < 0 { "-" } else { "" };
        format!("{sign}{}", fixed(u64::from(deci.unsigned_abs()), 1))
    })
}

/// "16.7 km/h" or "10.4 mph": one decimal, for messages.
#[must_use]
pub fn speed_label(speed: Speed, units: Units) -> String {
    // At most 65535 + 5: no overflow.
    let tenths = (display_centi(speed, units) + 5) / 10;
    let unit = match units {
        Units::Metric => "km/h",
        Units::Imperial => "mph",
    };
    format!("{}.{} {unit}", tenths / 10, tenths % 10)
}

/// A ramp rate (0.01 km/h per second) for Settings: "1.0 km/h/s", "0.15 km/h/s" (metric, one
/// decimal unless the rate has two); "0.62 mph/s" (imperial, always two decimals, so that the
/// 0.1 km/h per second steps stay apart: 0.06, 0.12, 0.19 mph/s).
#[must_use]
pub fn ramp_rate_label(centi_kmh_per_s: u16, units: Units) -> String {
    let unit = match units {
        Units::Metric => "km/h/s",
        Units::Imperial => "mph/s",
    };
    format!("{} {unit}", ramp_rate_number(centi_kmh_per_s, units))
}

/// The number of [`ramp_rate_label`] alone ("1.0", "0.15", "0.62"), for typing over it.
#[must_use]
pub fn ramp_rate_number(centi_kmh_per_s: u16, units: Units) -> String {
    let centi = display_centi(Speed::from_centi_kmh(centi_kmh_per_s), units);
    match units {
        Units::Metric if centi.is_multiple_of(10) => format!("{}.{}", centi / 100, centi / 10 % 10),
        Units::Metric | Units::Imperial => format!("{}.{:02}", centi / 100, centi % 100),
    }
}

/// "12 %", "2.5 %", "−1 %": for messages.
#[must_use]
pub fn incline_label(incline: Incline) -> String {
    let deci = incline.deci_percent();
    let sign = if deci < 0 { "−" } else { "" };
    format!("{sign}{} %", fixed(u64::from(deci.unsigned_abs()), 1))
}

// --- parsing ------------------------------------------------------------------------------------

/// A non-negative decimal with at most `scale` decimals, scaled by `10^scale`. `,` counts as the
/// decimal point. `None` for anything else, too many decimals or overflow.
fn decimal(text: &str, scale: u32) -> Option<u64> {
    let text = text.trim();
    let (whole, frac) = match text.split_once(['.', ',']) {
        Some((w, f)) => (w, f),
        None => (text, ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let decimals = u32::try_from(frac.len()).ok()?;
    if decimals > scale {
        return None;
    }
    let mut value = 0u64;
    for b in whole.bytes().chain(frac.bytes()) {
        value = value.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    value.checked_mul(10u64.checked_pow(scale - decimals)?)
}

/// Plain digits, no sign.
fn integer(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Two digits, 00 to 59.
fn sixty(text: &str) -> Option<u64> {
    if text.len() != 2 {
        return None;
    }
    integer(text).filter(|&v| v < 60)
}

/// `text` without a case-insensitive `suffix`, if it ends with it.
fn strip_suffix_ci<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let split = text.len().checked_sub(suffix.len())?;
    let (head, tail) = (text.get(..split)?, text.get(split..)?);
    tail.eq_ignore_ascii_case(suffix).then_some(head)
}

/// `text` trimmed and without the unit typed behind it, and the units to read it in: those of
/// the typed unit, else `shown`, the display units.
fn typed_unit<'a>(text: &'a str, shown: Units, suffixes: &[(&str, Units)]) -> (&'a str, Units) {
    let text = text.trim();
    suffixes
        .iter()
        .find_map(|&(suffix, units)| Some((strip_suffix_ci(text, suffix)?.trim_end(), units)))
        .unwrap_or((text, shown))
}

/// Step time: "m:ss", "h:mm:ss" or whole minutes.
///
/// A number pad has no colon, so a point or a comma separates as well ("6.30" is 6:30, not six
/// and a half minutes).
///
/// # Errors
///
/// A message for junk, zero, or more than [`MAX_STEP_TIME`].
pub fn parse_time(text: &str) -> Result<Duration, String> {
    const JUNK: &str = "End: type m:ss, h:mm:ss or minutes, for example 6:30 or 6.30.";
    let text = text.trim();
    let parts: Vec<&str> = text.split([':', '.', ',']).collect();
    let secs = match parts.as_slice() {
        [minutes] => integer(minutes).and_then(|m| m.checked_mul(60)),
        [minutes, secs] => integer(minutes)
            .zip(sixty(secs))
            .and_then(|(m, s)| m.checked_mul(60)?.checked_add(s)),
        [hours, minutes, secs] => match (integer(hours), sixty(minutes), sixty(secs)) {
            (Some(h), Some(m), Some(s)) => {
                h.checked_mul(3600).and_then(|h| h.checked_add(m * 60 + s))
            }
            _ => None,
        },
        _ => None,
    }
    .ok_or_else(|| JUNK.to_owned())?;
    if secs == 0 {
        return Err("End: a step needs more than 0:00.".to_owned());
    }
    if secs > MAX_STEP_TIME.as_secs() {
        return Err("End: at most 24:00:00.".to_owned());
    }
    Ok(Duration::from_secs(secs))
}

/// Step distance: "400 m", "1.5 km", "1 mi" or whole metres.
///
/// # Errors
///
/// A message for junk, zero, or more than [`MAX_STEP_DISTANCE_M`].
pub fn parse_distance(text: &str) -> Result<Distance, String> {
    const JUNK: &str = "Distance: type 400 m, 1.5 km or 1 mi.";
    let text = text.trim();
    let metres = if let Some(km) = strip_suffix_ci(text, "km") {
        decimal(km, 3)
    } else if let Some(mi) = strip_suffix_ci(text, "mi") {
        decimal(mi, 3).and_then(times_km_per_mile)
    } else if let Some(m) = strip_suffix_ci(text, "m") {
        integer(m)
    } else {
        integer(text)
    }
    .ok_or_else(|| JUNK.to_owned())?;
    if metres == 0 {
        return Err("Distance: a step needs more than 0 m.".to_owned());
    }
    if metres > u64::from(MAX_STEP_DISTANCE_M) {
        return Err("Distance: at most 1000 km.".to_owned());
    }
    Ok(Distance::from_metres(
        u32::try_from(metres).unwrap_or(MAX_STEP_DISTANCE_M),
    ))
}

/// Pace "m:ss" or whole minutes, per km (metric) or per mile (imperial).
///
/// A number pad has no colon, so a point or a comma separates as well ("4.25" is 4:25, not
/// four and a quarter minutes), and three or four digits alone end in the seconds ("425" is
/// 4:25, "1030" is 10:30). One or two digits are whole minutes. A unit typed behind it
/// ("5:30 /km", "8:51 /mi") wins over `units`.
///
/// # Errors
///
/// A message for junk, 0:00, a pace too fast for any belt speed, or one too slow to store.
pub fn parse_pace(text: &str, units: Units) -> Result<Pace, String> {
    const JUNK: &str = "Pace: type minutes and seconds, for example 5:30, 5.30 or 530.";
    let (text, units) = typed_unit(
        text,
        units,
        &[("/km", Units::Metric), ("/mi", Units::Imperial)],
    );
    let digits_only = (3..=4).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    let parts = if digits_only {
        Some(text.split_at(text.len() - 2))
    } else {
        text.split_once([':', '.', ','])
    };
    // Whole minutes alone are a full-minute pace: "4" is 4:00.
    let total = match parts {
        Some((minutes, secs)) => integer(minutes)
            .zip(sixty(secs))
            .and_then(|(m, s)| m.checked_mul(60)?.checked_add(s)),
        None => integer(text).and_then(|m| m.checked_mul(60)),
    }
    .ok_or_else(|| JUNK.to_owned())?;
    if total == 0 {
        return Err("Pace: 0:00 has no belt speed.".to_owned());
    }
    let per_km = match units {
        Units::Metric => total,
        Units::Imperial => div_km_per_mile(total).unwrap_or(u64::MAX),
    };
    let per_km = u16::try_from(per_km).map_err(|_| "Pace: too slow.".to_owned())?;
    let pace = Pace::from_secs_per_km(per_km);
    // Faster than the largest belt speed there is: it would have no speed at all.
    if pace.to_speed(Speed::from_centi_kmh(1)).is_none() {
        return Err("Pace: too fast for a treadmill.".to_owned());
    }
    Ok(pace)
}

/// [`typed_unit`] of a speed: "km/h", "kmh" or "mph".
pub(super) fn typed_speed_unit(text: &str, shown: Units) -> (&str, Units) {
    const SUFFIXES: [(&str, Units); 3] = [
        ("km/h", Units::Metric),
        ("kmh", Units::Metric),
        ("mph", Units::Imperial),
    ];
    typed_unit(text, shown, &SUFFIXES)
}

/// Speed in km/h (metric) or mph (imperial), at most two decimals. A unit typed behind it
/// ("12 km/h", "7.5 mph") wins over `units`.
///
/// # Errors
///
/// A message for junk or a speed above the FTMS range (655.35 km/h).
pub fn parse_speed(text: &str, units: Units) -> Result<Speed, String> {
    const JUNK: &str = "Speed: type a number such as 12.5.";
    let (text, units) = typed_speed_unit(text, units);
    let centi = decimal(text, 2).ok_or_else(|| JUNK.to_owned())?;
    let centi_kmh = match units {
        Units::Metric => Some(centi),
        Units::Imperial => times_km_per_mile(centi),
    };
    centi_kmh
        .and_then(|v| u16::try_from(v).ok())
        .map(Speed::from_centi_kmh)
        .ok_or_else(|| "Speed: too fast.".to_owned())
}

/// Incline in %, at most one decimal, may be negative; "" keeps the incline.
///
/// # Errors
///
/// A message for junk or a value outside −3276.8 to 3276.7 %.
pub fn parse_incline(text: &str) -> Result<Option<Incline>, String> {
    const JUNK: &str = "Incline: type a number such as 2.5, or leave it empty.";
    let mut text = text.trim();
    if let Some(head) = text.strip_suffix('%') {
        text = head.trim_end();
    }
    if text.is_empty() {
        return Ok(None);
    }
    let (negative, digits) = match text.strip_prefix(['-', '−']) {
        Some(rest) => (true, rest.trim_start()),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let deci = decimal(digits, 1).ok_or_else(|| JUNK.to_owned())?;
    let signed = i64::try_from(deci).map_err(|_| JUNK.to_owned())?;
    let signed = if negative { -signed } else { signed };
    i16::try_from(signed)
        .map(|d| Some(Incline::from_deci_percent(d)))
        .map_err(|_| "Incline: out of range.".to_owned())
}

/// A note: trimmed, cut to [`MAX_NOTE_CHARS`], `None` when empty.
#[must_use]
pub fn parse_note(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| cut(text, MAX_NOTE_CHARS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramp_rate_reads_in_the_display_units() {
        assert_eq!(ramp_rate_label(10, Units::Metric), "0.1 km/h/s");
        assert_eq!(ramp_rate_label(100, Units::Metric), "1.0 km/h/s");
        assert_eq!(ramp_rate_label(300, Units::Metric), "3.0 km/h/s");
        assert_eq!(ramp_rate_label(15, Units::Metric), "0.15 km/h/s");
        assert_eq!(ramp_rate_label(10, Units::Imperial), "0.06 mph/s");
        assert_eq!(ramp_rate_label(20, Units::Imperial), "0.12 mph/s");
        assert_eq!(ramp_rate_label(100, Units::Imperial), "0.62 mph/s");
        assert_eq!(ramp_rate_label(300, Units::Imperial), "1.86 mph/s");
    }

    #[test]
    fn a_typed_unit_wins_over_the_display_units() {
        let pace = |text, units| parse_pace(text, units).map(Pace::secs_per_km);
        assert_eq!(pace("5:00/km", Units::Imperial), Ok(300));
        assert_eq!(pace("8:51 /mi", Units::Metric), Ok(330));
        assert_eq!(pace("5:00", Units::Metric), Ok(300));
        let speed = |text, units| parse_speed(text, units).map(Speed::centi_kmh);
        assert_eq!(speed("12 km/h", Units::Imperial), Ok(1200));
        assert_eq!(speed("12KMH", Units::Imperial), Ok(1200));
        assert_eq!(speed("10 mph", Units::Metric), Ok(1609));
        assert_eq!(speed("10", Units::Imperial), Ok(1609));
    }

    #[test]
    fn time_formats_below_and_above_an_hour() {
        assert_eq!(time_text(Duration::from_secs(40)), "0:40");
        assert_eq!(time_text(Duration::from_secs(300)), "5:00");
        assert_eq!(time_text(Duration::from_secs(3599)), "59:59");
        assert_eq!(time_text(Duration::from_secs(3600)), "1:00:00");
        assert_eq!(time_text(Duration::from_secs(3661)), "1:01:01");
    }

    #[test]
    fn distance_formats_metres_below_a_kilometre() {
        assert_eq!(distance_text(Distance::from_metres(999)), "999 m");
        assert_eq!(distance_text(Distance::from_metres(1000)), "1 km");
        assert_eq!(distance_text(Distance::from_metres(1500)), "1.5 km");
        assert_eq!(distance_text(Distance::from_metres(1609)), "1.609 km");
    }

    #[test]
    fn pace_and_speed_format_in_the_display_units() {
        let pace = Pace::from_secs_per_km(330);
        assert_eq!(pace_text(pace, Units::Metric), "5:30");
        // 330 s/km × 1.609344 = 531.08 s/mi.
        assert_eq!(pace_text(pace, Units::Imperial), "8:51");
        assert_eq!(
            speed_text(Speed::from_centi_kmh(1250), Units::Metric),
            "12.5"
        );
        assert_eq!(speed_text(Speed::from_centi_kmh(1000), Units::Metric), "10");
        assert_eq!(
            speed_text(Speed::from_centi_kmh(1609), Units::Imperial),
            "10"
        );
        assert_eq!(incline_text(None), "");
        assert_eq!(incline_text(Some(Incline::from_deci_percent(-15))), "-1.5");
        assert_eq!(
            speed_label(Speed::from_centi_kmh(1670), Units::Metric),
            "16.7 km/h"
        );
        assert_eq!(incline_label(Incline::from_deci_percent(120)), "12 %");
    }

    /// The rule for incline in messages: one decimal only where the value has a fractional
    /// part (machines step in 0.5 % or 0.1 %), none for whole percents.
    #[test]
    fn incline_label_shows_a_decimal_only_when_there_is_one() {
        assert_eq!(incline_label(Incline::from_deci_percent(0)), "0 %");
        assert_eq!(incline_label(Incline::from_deci_percent(5)), "0.5 %");
        assert_eq!(incline_label(Incline::from_deci_percent(150)), "15 %");
        assert_eq!(incline_label(Incline::from_deci_percent(-15)), "−1.5 %");
        assert_eq!(
            incline_label(Incline::from_deci_percent(i16::MIN)),
            "−3276.8 %"
        );
        assert_eq!(
            incline_label(Incline::from_deci_percent(i16::MAX)),
            "3276.7 %"
        );
    }

    #[test]
    fn speed_label_has_one_decimal_in_either_unit() {
        assert_eq!(speed_label(Speed::ZERO, Units::Imperial), "0.0 mph");
        assert_eq!(
            speed_label(Speed::from_centi_kmh(1200), Units::Metric),
            "12.0 km/h"
        );
        assert_eq!(
            speed_label(Speed::from_centi_kmh(1200), Units::Imperial),
            "7.5 mph"
        );
        assert_eq!(
            speed_label(Speed::from_centi_kmh(u16::MAX), Units::Metric),
            "655.4 km/h"
        );
        assert_eq!(
            speed_label(Speed::from_centi_kmh(u16::MAX), Units::Imperial),
            "407.2 mph"
        );
    }

    #[test]
    fn time_parses_every_form() {
        assert_eq!(parse_time("5:00"), Ok(Duration::from_secs(300)));
        assert_eq!(parse_time(" 1:02:03 "), Ok(Duration::from_secs(3723)));
        assert_eq!(parse_time("7"), Ok(Duration::from_secs(420)));
        // A number pad has no colon.
        assert_eq!(parse_time("6.30"), Ok(Duration::from_secs(390)));
        assert_eq!(parse_time("6,30"), Ok(Duration::from_secs(390)));
        assert_eq!(parse_time("1.02.03"), Ok(Duration::from_secs(3723)));
        assert!(parse_time("6.5").is_err());
        assert!(parse_time("6.60").is_err());
        assert!(parse_time("0.00").is_err());
    }

    #[test]
    fn time_zero_is_refused() {
        assert!(parse_time("0:00").is_err());
        assert!(parse_time("0").is_err());
    }

    #[test]
    fn time_smallest_is_one_second() {
        assert_eq!(parse_time("0:01"), Ok(Duration::from_secs(1)));
    }

    #[test]
    fn time_at_the_maximum_is_kept_and_one_past_refused() {
        assert_eq!(parse_time("24:00:00"), Ok(MAX_STEP_TIME));
        assert_eq!(
            parse_time("24:00:01"),
            Err("End: at most 24:00:00.".to_owned())
        );
    }

    #[test]
    fn time_overflow_and_junk_are_refused() {
        assert!(parse_time("99999999999999999999").is_err());
        assert!(parse_time("5:60").is_err());
        assert!(parse_time("5:5").is_err());
        assert!(parse_time("").is_err());
        assert!(parse_time("abc").is_err_and(|e| e.starts_with("End:")));
    }

    #[test]
    fn distance_parses_every_form() {
        assert_eq!(parse_distance("400 m"), Ok(Distance::from_metres(400)));
        assert_eq!(parse_distance("1.5km"), Ok(Distance::from_metres(1500)));
        assert_eq!(parse_distance("1 mi"), Ok(Distance::from_metres(1609)));
        assert_eq!(parse_distance("800"), Ok(Distance::from_metres(800)));
    }

    #[test]
    fn distance_zero_and_one_past_the_maximum_are_refused() {
        assert!(parse_distance("0 m").is_err());
        assert_eq!(
            parse_distance("1000 km"),
            Ok(Distance::from_metres(1_000_000))
        );
        assert!(parse_distance("1000001").is_err());
        assert!(parse_distance("1.2345 km").is_err());
        assert!(parse_distance("far").is_err_and(|e| e.starts_with("Distance:")));
    }

    #[test]
    fn pace_of_whole_minutes_is_a_full_minute_pace() {
        assert_eq!(
            parse_pace("4", Units::Metric),
            parse_pace("4:00", Units::Metric)
        );
        assert_eq!(
            parse_pace(" 6 /km", Units::Metric),
            parse_pace("6:00", Units::Metric)
        );
        // Zero, one digit of seconds and junk stay errors; 99 minutes is the most that two
        // digits say.
        assert!(parse_pace("0", Units::Metric).is_err());
        assert!(parse_pace("4.5", Units::Metric).is_err());
        assert!(parse_pace("", Units::Metric).is_err());
        assert_eq!(
            parse_pace("99", Units::Metric),
            Ok(Pace::from_secs_per_km(5940))
        );
    }

    #[test]
    fn pace_typed_on_a_number_pad_needs_no_colon() {
        let pace = Ok(Pace::from_secs_per_km(265));
        assert_eq!(parse_pace("4.25", Units::Metric), pace);
        assert_eq!(parse_pace("4,25", Units::Metric), pace);
        assert_eq!(parse_pace("425", Units::Metric), pace);
        assert_eq!(parse_pace("0425", Units::Metric), pace);
        assert_eq!(
            parse_pace("1030", Units::Metric),
            Ok(Pace::from_secs_per_km(630))
        );
        // Seconds are below sixty in every form; five digits are no pace.
        assert!(parse_pace("460", Units::Metric).is_err());
        assert!(parse_pace("4.60", Units::Metric).is_err());
        assert!(parse_pace("10300", Units::Metric).is_err());
        assert!(parse_pace("4.2.5", Units::Metric).is_err());
    }

    #[test]
    fn pace_parses_in_the_display_unit() {
        assert_eq!(
            parse_pace("5:30", Units::Metric),
            Ok(Pace::from_secs_per_km(330))
        );
        // 8:51 /mi = 531 s/mi = 329.95 s/km.
        assert_eq!(
            parse_pace("8:51", Units::Imperial),
            Ok(Pace::from_secs_per_km(330))
        );
    }

    #[test]
    fn pace_zero_is_refused() {
        assert_eq!(
            parse_pace("0:00", Units::Metric),
            Err("Pace: 0:00 has no belt speed.".to_owned())
        );
    }

    #[test]
    fn pace_without_a_belt_speed_is_refused() {
        // 5 s/km would be 720 km/h, above the FTMS range; 6 s/km is 600 km/h.
        assert!(parse_pace("0:05", Units::Metric).is_err());
        assert_eq!(
            parse_pace("0:06", Units::Metric),
            Ok(Pace::from_secs_per_km(6))
        );
    }

    #[test]
    fn pace_above_the_stored_range_is_refused() {
        assert_eq!(
            parse_pace("1092:15", Units::Metric),
            Ok(Pace::from_secs_per_km(65535))
        );
        assert_eq!(
            parse_pace("1092:16", Units::Metric),
            Err("Pace: too slow.".to_owned())
        );
    }

    #[test]
    fn speed_parses_in_the_display_unit() {
        assert_eq!(
            parse_speed("12.5", Units::Metric),
            Ok(Speed::from_centi_kmh(1250))
        );
        assert_eq!(
            parse_speed("10 mph", Units::Imperial),
            Ok(Speed::from_centi_kmh(1609))
        );
        assert_eq!(parse_speed("0", Units::Metric), Ok(Speed::ZERO));
    }

    #[test]
    fn speed_with_three_decimals_is_refused() {
        assert!(parse_speed("12.345", Units::Metric).is_err());
    }

    #[test]
    fn speed_at_the_maximum_is_kept_and_one_past_refused() {
        assert_eq!(
            parse_speed("655.35", Units::Metric),
            Ok(Speed::from_centi_kmh(u16::MAX))
        );
        assert_eq!(
            parse_speed("655.36", Units::Metric),
            Err("Speed: too fast.".to_owned())
        );
        assert!(parse_speed("99999999999999999999", Units::Metric).is_err());
    }

    #[test]
    fn incline_parses_signs_and_empty() {
        assert_eq!(parse_incline(""), Ok(None));
        assert_eq!(
            parse_incline("2.5"),
            Ok(Some(Incline::from_deci_percent(25)))
        );
        assert_eq!(
            parse_incline("-1 %"),
            Ok(Some(Incline::from_deci_percent(-10)))
        );
        assert_eq!(
            parse_incline("−3"),
            Ok(Some(Incline::from_deci_percent(-30)))
        );
    }

    #[test]
    fn incline_limits_are_the_i16_range() {
        assert_eq!(
            parse_incline("3276.7"),
            Ok(Some(Incline::from_deci_percent(i16::MAX)))
        );
        assert!(parse_incline("3276.8").is_err());
        assert_eq!(
            parse_incline("-3276.8"),
            Ok(Some(Incline::from_deci_percent(i16::MIN)))
        );
        assert!(parse_incline("-3276.9").is_err());
        assert!(parse_incline("2.55").is_err());
    }

    #[test]
    fn note_is_trimmed_and_cut() {
        assert_eq!(parse_note("   "), None);
        assert_eq!(parse_note(" relax "), Some("relax".to_owned()));
        let long = "é".repeat(MAX_NOTE_CHARS + 1);
        assert_eq!(
            parse_note(&long).map(|n| n.chars().count()),
            Some(MAX_NOTE_CHARS)
        );
    }
}
