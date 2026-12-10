//! Decimal text to integer FTMS units and back, without floating point.
//!
//! Speeds are 0.01 km/h (`u16`), inclines 0.1 % (`i16`), durations 0.1 s. A value finer than the
//! unit is refused rather than rounded, so what the operator typed is what is sent or refused.

/// Longest accepted number text, sign and point included.
pub const MAX_NUMBER_LEN: usize = 12;

/// Parses `text` as a decimal with at most `decimals` significant fraction digits and returns
/// it scaled by `10^decimals`.
///
/// Accepts an optional sign (`-` only if `signed`), digits, and an optional point with digits on
/// at least one side. Extra fraction digits are accepted only if they are zeros.
///
/// # Errors
///
/// A short message for empty text, text over [`MAX_NUMBER_LEN`], anything that is not a plain
/// decimal (`nan`, `inf`, `1e3`, `0x10`, spaces), a negative value when `!signed`, a value finer
/// than the unit, or a magnitude above `i64` range.
pub fn parse_fixed(text: &str, decimals: u32, signed: bool) -> Result<i64, String> {
    if text.is_empty() {
        return Err("missing number".to_owned());
    }
    if text.len() > MAX_NUMBER_LEN {
        return Err(format!(
            "number too long (at most {MAX_NUMBER_LEN} characters)"
        ));
    }
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if negative && !signed {
        return Err(format!("{text:?} must not be negative"));
    }
    let (int_part, frac_part) = body.split_once('.').unwrap_or((body, ""));
    let digits_only = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (int_part.is_empty() && frac_part.is_empty())
        || !digits_only(int_part)
        || !digits_only(frac_part)
    {
        return Err(format!("{text:?} is not a decimal number"));
    }
    let wanted = usize::try_from(decimals).unwrap_or(usize::MAX);
    let (kept, extra) = frac_part.split_at(frac_part.len().min(wanted));
    if extra.bytes().any(|b| b != b'0') {
        return Err(format!(
            "{text:?} is finer than the unit (at most {decimals} decimals)"
        ));
    }
    let mut value: i64 = 0;
    let too_large = || format!("{text:?} is too large");
    for b in int_part.bytes().chain(kept.bytes()) {
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(i64::from(b - b'0')))
            .ok_or_else(too_large)?;
    }
    for _ in kept.len()..wanted {
        value = value.checked_mul(10).ok_or_else(too_large)?;
    }
    Ok(if negative { -value } else { value })
}

/// A speed in 0.01 km/h from km/h text, `0` to `655.35`.
///
/// # Errors
///
/// As [`parse_fixed`], plus a value above the `uint16` field.
pub fn parse_speed(text: &str) -> Result<u16, String> {
    let v = parse_fixed(text, 2, false)?;
    u16::try_from(v).map_err(|_| format!("{text:?} km/h is out of the FTMS speed field"))
}

/// An incline in 0.1 % from percent text, `-3276.8` to `3276.7`.
///
/// # Errors
///
/// As [`parse_fixed`], plus a value outside the `sint16` field.
pub fn parse_incline(text: &str) -> Result<i16, String> {
    let v = parse_fixed(text, 1, true)?;
    i16::try_from(v).map_err(|_| format!("{text:?} % is out of the FTMS inclination field"))
}

/// A duration in 0.1 s from seconds text, `0` to `max_secs`.
///
/// # Errors
///
/// As [`parse_fixed`], plus a value above `max_secs`.
pub fn parse_tenths(text: &str, max_secs: u32) -> Result<u32, String> {
    let v = parse_fixed(text, 1, false)?;
    let max = i64::from(max_secs) * 10;
    if v > max {
        return Err(format!("{text:?} s is more than {max_secs} s"));
    }
    u32::try_from(v).map_err(|_| format!("{text:?} s is out of range"))
}

/// `1234` as `"12.34"`.
#[must_use]
pub fn kmh(centi: u16) -> String {
    format!("{}.{:02}", centi / 100, centi % 100)
}

/// `-15` as `"-1.5"`.
#[must_use]
pub fn pct(deci: i16) -> String {
    let sign = if deci < 0 { "-" } else { "" };
    let abs = deci.unsigned_abs();
    format!("{sign}{}.{}", abs / 10, abs % 10)
}

/// A whole-millisecond count as seconds with three decimals.
#[must_use]
pub fn secs(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_values() {
        assert_eq!(parse_speed("5"), Ok(500));
        assert_eq!(parse_speed("5.5"), Ok(550));
        assert_eq!(parse_speed("5.25"), Ok(525));
        assert_eq!(parse_speed(".5"), Ok(50));
        assert_eq!(parse_speed("5."), Ok(500));
        assert_eq!(parse_speed("+5"), Ok(500));
        assert_eq!(parse_incline("-1.5"), Ok(-15));
    }

    #[test]
    fn zero_and_field_limits() {
        assert_eq!(parse_speed("0"), Ok(0));
        assert_eq!(parse_speed("655.35"), Ok(u16::MAX));
        assert!(parse_speed("655.36").is_err());
        assert_eq!(parse_incline("3276.7"), Ok(i16::MAX));
        assert!(parse_incline("3276.8").is_err());
        assert_eq!(parse_incline("-3276.8"), Ok(i16::MIN));
        assert!(parse_incline("-3276.9").is_err());
    }

    #[test]
    fn finer_than_unit_is_refused_unless_zero() {
        assert!(parse_speed("5.255").is_err());
        assert_eq!(parse_speed("5.250"), Ok(525));
        assert!(parse_incline("1.25").is_err());
    }

    #[test]
    fn negative_speed_is_refused() {
        assert!(parse_speed("-1").is_err());
        assert!(parse_speed("-0").is_err());
    }

    #[test]
    fn not_numbers() {
        for bad in [
            "", ".", "-", "+", "nan", "NaN", "inf", "1e3", "0x10", "1,5", " 1", "1 ", "1..2",
            "--1", "5km",
        ] {
            assert!(parse_speed(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn huge_and_long_numbers() {
        assert!(parse_speed("99999999999").is_err());
        assert!(
            parse_speed("1234567890123").is_err(),
            "over the length limit"
        );
        assert!(parse_fixed("999999999999", 0, false).is_ok());
        assert!(
            parse_fixed("99999999999", 9, false).is_err(),
            "overflows i64 when scaled"
        );
    }

    #[test]
    fn durations() {
        assert_eq!(parse_tenths("2.5", 10), Ok(25));
        assert_eq!(parse_tenths("10", 10), Ok(100));
        assert!(parse_tenths("10.1", 10).is_err());
        assert_eq!(parse_tenths("0", 10), Ok(0));
    }

    #[test]
    fn formatting() {
        assert_eq!(kmh(0), "0.00");
        assert_eq!(kmh(1205), "12.05");
        assert_eq!(kmh(u16::MAX), "655.35");
        assert_eq!(pct(-15), "-1.5");
        assert_eq!(pct(-5), "-0.5");
        assert_eq!(pct(i16::MIN), "-3276.8");
        assert_eq!(pct(30), "3.0");
        assert_eq!(secs(3042), "3.042");
    }
}
