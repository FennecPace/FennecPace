//! TCX (Training Center XML, version 2) writer.
//!
//! One `Activity` with one `Lap` per lap (one lap over the whole run if there are none). The
//! records of a lap go into its `Track`; a pause starts a new `Track`. Speed and cadence go into
//! the trackpoint extension (`TPX`: `Speed`, `RunCadence`). No positions.
//!
//! Element names, order and value types follow the published XSDs (TrainingCenterDatabase v2,
//! ActivityExtension v2).
//!
//! Limits: a time outside years 1970 to 9999 (UTC) is an error ([`Error`]). Negative values are
//! written as 0; infinite or not-a-number values as 0 in required elements and left out of
//! optional ones.
//! Heart rate 0 is left out (the schema needs 1 to 255); cadence saturates at 254 (the schema
//! maximum). Lap calories: the run's calories split over the laps by moving time, the last lap
//! takes the rounding rest; saturates at 65535.

use core::fmt::Write as _;

use crate::{Activity, Lap, LapTrigger, Record, Sport};

const NS_TCD: &str = "http://www.garmin.com/xmlschemas/TrainingCenterDatabase/v2";
const NS_AX: &str = "http://www.garmin.com/xmlschemas/ActivityExtension/v2";
const NS_XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// 9999-12-31T23:59:59Z.
const UNIX_S_MAX: i64 = 253_402_300_799;

/// Why a run could not be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Error {
    /// A time of the run is before 1970 or after 9999 (UTC). Holds the Unix seconds.
    TimeOutOfRange(i64),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TimeOutOfRange(unix_s) => {
                write!(f, "time {unix_s} (Unix seconds) is outside 1970 to 9999")
            }
        }
    }
}

impl std::error::Error for Error {}

/// `YYYY-MM-DDThh:mm:ss[.mmm]Z` for a Unix time in milliseconds.
///
/// # Errors
///
/// [`Error::TimeOutOfRange`] before 1970 or after 9999.
pub fn date_time(unix_ms: i64) -> Result<String, Error> {
    let secs = unix_ms.div_euclid(1000);
    let millis = unix_ms.rem_euclid(1000);
    if !(0..=UNIX_S_MAX).contains(&secs) {
        return Err(Error::TimeOutOfRange(secs));
    }
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let mut out = format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    );
    if millis != 0 {
        let _ = write!(out, ".{millis:03}");
    }
    out.push('Z');
    Ok(out)
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (H. Hinnant's algorithm).
const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Escapes text for XML content and attributes; drops characters XML 1.0 does not allow.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if u32::from(c) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// The value clamped at 0 if it is finite, else `None`.
fn non_negative(value: f64) -> Option<f64> {
    if !value.is_finite() {
        None
    } else {
        Some(value.max(0.0))
    }
}

/// Milliseconds as seconds, for `xsd:double`.
#[allow(clippy::cast_precision_loss)] // ms counts stay far below 2^52
fn seconds(ms: u64) -> f64 {
    ms as f64 / 1000.0
}

const fn sport(sport: Sport) -> &'static str {
    match sport {
        Sport::TreadmillRun => "Running",
        // The schema has no walking.
        Sport::TreadmillWalk => "Other",
    }
}

const fn trigger(trigger: LapTrigger) -> &'static str {
    match trigger {
        LapTrigger::Manual | LapTrigger::SessionEnd => "Manual",
        LapTrigger::Time => "Time",
        LapTrigger::Distance => "Distance",
    }
}

/// The run's calories split over the laps by moving time; the last lap takes the rest.
fn lap_calories(total: Option<u32>, laps: &[Lap]) -> Vec<u16> {
    let total = u64::from(total.unwrap_or(0));
    let timer: u64 = laps.iter().map(|l| l.timer_ms).fold(0, u64::saturating_add);
    let mut left = total;
    let mut out = Vec::with_capacity(laps.len());
    for (i, lap) in laps.iter().enumerate() {
        let share = if i + 1 == laps.len() {
            left
        } else if timer == 0 {
            0
        } else {
            let share = u128::from(total) * u128::from(lap.timer_ms) / u128::from(timer);
            u64::try_from(share).unwrap_or(u64::MAX).min(left)
        };
        left -= share;
        out.push(u16::try_from(share).unwrap_or(u16::MAX));
    }
    out
}

fn heart_rate(out: &mut String, element: &str, indent: &str, value: Option<u8>) {
    if let Some(v) = value.filter(|&v| v > 0) {
        let _ = writeln!(out, "{indent}<{element}><Value>{v}</Value></{element}>");
    }
}

/// Writes one run as a TCX document.
///
/// # Errors
///
/// [`Error::TimeOutOfRange`] if the start or any time of the run is before 1970 or after 9999.
pub fn write(activity: &Activity) -> Result<String, Error> {
    let start_ms = activity
        .start_unix_s
        .checked_mul(1000)
        .ok_or(Error::TimeOutOfRange(activity.start_unix_s))?;
    let at =
        |t_ms: u64| date_time(start_ms.saturating_add(i64::try_from(t_ms).unwrap_or(i64::MAX)));

    let laps = activity.laps_or_whole();
    let calories = lap_calories(activity.calories_kcal, &laps);
    let records = activity.sorted_records();

    // Lap of each record: the last lap that starts at or before it, else the first.
    let lap_of =
        |r: &Record| -> usize { laps.iter().rposition(|l| l.start_ms <= r.t_ms).unwrap_or(0) };
    let paused_between = |a: u64, b: u64| {
        activity
            .pauses
            .iter()
            .any(|p| p.start_ms >= a && p.start_ms < b)
    };

    let mut out = String::with_capacity(256 + records.len() * 220);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(
        out,
        "<TrainingCenterDatabase xmlns=\"{NS_TCD}\" xmlns:ns3=\"{NS_AX}\" xmlns:xsi=\"{NS_XSI}\">"
    );
    out.push_str("  <Activities>\n");
    let _ = writeln!(out, "    <Activity Sport=\"{}\">", sport(activity.sport));
    let _ = writeln!(out, "      <Id>{}</Id>", at(0)?);

    let mut next = 0;
    for (index, lap) in laps.iter().enumerate() {
        let _ = writeln!(out, "      <Lap StartTime=\"{}\">", at(lap.start_ms)?);
        let _ = writeln!(
            out,
            "        <TotalTimeSeconds>{:.3}</TotalTimeSeconds>",
            seconds(lap.timer_ms)
        );
        let _ = writeln!(
            out,
            "        <DistanceMeters>{:.2}</DistanceMeters>",
            non_negative(lap.distance_m).unwrap_or(0.0)
        );
        if let Some(max) = non_negative(lap.max_speed_m_per_s) {
            let _ = writeln!(out, "        <MaximumSpeed>{max:.3}</MaximumSpeed>");
        }
        let _ = writeln!(out, "        <Calories>{}</Calories>", calories[index]);
        heart_rate(
            &mut out,
            "AverageHeartRateBpm",
            "        ",
            lap.avg_heart_rate,
        );
        heart_rate(
            &mut out,
            "MaximumHeartRateBpm",
            "        ",
            lap.max_heart_rate,
        );
        out.push_str("        <Intensity>Active</Intensity>\n");
        let _ = writeln!(
            out,
            "        <TriggerMethod>{}</TriggerMethod>",
            trigger(lap.trigger)
        );

        let mut in_track = false;
        let mut previous: Option<u64> = None;
        while next < records.len() && (index + 1 == laps.len() || lap_of(&records[next]) == index) {
            let r = &records[next];
            next += 1;
            if in_track && previous.is_some_and(|p| paused_between(p, r.t_ms)) {
                out.push_str("        </Track>\n");
                in_track = false;
            }
            if !in_track {
                out.push_str("        <Track>\n");
                in_track = true;
            }
            previous = Some(r.t_ms);
            trackpoint(&mut out, r, &at(r.t_ms)?);
        }
        if in_track {
            out.push_str("        </Track>\n");
        }
        out.push_str("      </Lap>\n");
    }

    let device = &activity.device;
    let name = escape(device.product_name.trim());
    let mut version = device.software_version.trim().split('.');
    let mut part = || {
        version
            .next()
            .and_then(|p| p.parse::<u32>().ok())
            .map_or(0, |v| u16::try_from(v).unwrap_or(u16::MAX))
    };
    let (major, minor, build) = (part(), part(), part());
    out.push_str("      <Creator xsi:type=\"Device_t\">\n");
    let _ = writeln!(out, "        <Name>{name}</Name>");
    out.push_str("        <UnitId>0</UnitId>\n");
    out.push_str("        <ProductID>0</ProductID>\n");
    let _ = writeln!(
        out,
        "        <Version><VersionMajor>{major}</VersionMajor><VersionMinor>{minor}</VersionMinor>\
         <BuildMajor>{build}</BuildMajor><BuildMinor>0</BuildMinor></Version>"
    );
    out.push_str("      </Creator>\n");
    out.push_str("    </Activity>\n");
    out.push_str("  </Activities>\n");
    out.push_str("</TrainingCenterDatabase>\n");
    Ok(out)
}

fn trackpoint(out: &mut String, r: &Record, time: &str) {
    out.push_str("          <Trackpoint>\n");
    let _ = writeln!(out, "            <Time>{time}</Time>");
    if let Some(d) = non_negative(r.distance_m) {
        let _ = writeln!(out, "            <DistanceMeters>{d:.2}</DistanceMeters>");
    }
    heart_rate(out, "HeartRateBpm", "            ", r.heart_rate);
    let speed = non_negative(r.speed_m_per_s);
    let cadence = r.cadence.map(|c| c.min(254));
    if speed.is_some() || cadence.is_some() {
        out.push_str("            <Extensions><ns3:TPX>");
        if let Some(s) = speed {
            let _ = write!(out, "<ns3:Speed>{s:.3}</ns3:Speed>");
        }
        if let Some(c) = cadence {
            let _ = write!(out, "<ns3:RunCadence>{c}</ns3:RunCadence>");
        }
        out.push_str("</ns3:TPX></Extensions>\n");
    }
    out.push_str("          </Trackpoint>\n");
}

#[cfg(test)]
mod tests;
