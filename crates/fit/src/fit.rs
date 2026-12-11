//! FIT activity file encoder.
//!
//! File layout: 14-byte header (with header CRC), definition and data messages (normal headers,
//! little-endian), then the CRC-16 of everything before it.
//!
//! Message order: `file_id`, `device_info`, timer start event, records with the timer stop and
//! start events of the pauses in time order, timer stop event, laps, session, activity. This is
//! the order of the activity recipe in the official FIT SDK.
//!
//! Limits: a time outside the FIT `date_time` range is an error ([`Error`]). Every other value
//! saturates at the largest valid value of its field (one below the field's invalid value);
//! negative distances, speeds and durations become 0; a value that is not a number is written as
//! the field's invalid value (absent).

use crate::crc::crc16;
use crate::{Activity, LapTrigger, Pause, Record, Sport};

/// Seconds from the Unix epoch to the FIT epoch, 1989-12-31 00:00:00 UTC.
pub const FIT_EPOCH_UNIX_S: i64 = 631_065_600;

/// Smallest absolute FIT `date_time`; smaller values mean seconds since device power-up.
pub const DATE_TIME_MIN: u32 = 0x1000_0000;

/// Largest FIT `date_time` that is not the invalid value.
pub const DATE_TIME_MAX: u32 = 0xFFFF_FFFE;

/// Header length (with header CRC).
pub const HEADER_LEN: usize = 14;

/// Protocol version 2.0, as the official SDK writes it.
const PROTOCOL_VERSION: u8 = 0x20;

/// Profile 21.223 (major * 1000 + minor, as the official SDK writes it).
const PROFILE_VERSION: u16 = 21_223;

/// Manufacturer "development".
pub const MANUFACTURER_DEVELOPMENT: u16 = 255;

/// Neutral product id (the activity recipe of the official SDK uses 0 with "development").
pub const PRODUCT_ID: u16 = 0;

/// Why a run could not be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Error {
    /// A time of the run (start, a record, a pause, a lap or the end) falls outside the FIT
    /// `date_time` range: before 1998-07-30 or after 2126-02-06 (UTC). Holds the Unix seconds.
    TimeOutOfRange(i64),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TimeOutOfRange(unix_s) => {
                write!(
                    f,
                    "time {unix_s} (Unix seconds) is outside the FIT date range"
                )
            }
        }
    }
}

impl std::error::Error for Error {}

// Base types (type number | endian flag 0x80 for multi-byte types).
pub(crate) mod base {
    pub const ENUM: u8 = 0x00;
    pub const UINT8: u8 = 0x02;
    pub const SINT16: u8 = 0x83;
    pub const UINT16: u8 = 0x84;
    pub const UINT32: u8 = 0x86;
    pub const STRING: u8 = 0x07;
}

// Global message numbers.
pub(crate) mod mesg {
    pub const FILE_ID: u16 = 0;
    pub const SESSION: u16 = 18;
    pub const LAP: u16 = 19;
    pub const RECORD: u16 = 20;
    pub const EVENT: u16 = 21;
    pub const DEVICE_INFO: u16 = 23;
    pub const ACTIVITY: u16 = 34;
}

// Enum values.
const FILE_ACTIVITY: u8 = 4;
const DEVICE_INDEX_CREATOR: u8 = 0;
const EVENT_TIMER: u8 = 0;
const EVENT_SESSION: u8 = 8;
const EVENT_LAP: u8 = 9;
const EVENT_ACTIVITY: u8 = 26;
const EVENT_TYPE_START: u8 = 0;
const EVENT_TYPE_STOP: u8 = 1;
const SPORT_RUNNING: u8 = 1;
const SPORT_WALKING: u8 = 11;
const SUB_SPORT_TREADMILL: u8 = 1;
const SUB_SPORT_INDOOR_WALKING: u8 = 27;
const SESSION_TRIGGER_ACTIVITY_END: u8 = 0;
const ACTIVITY_TYPE_MANUAL: u8 = 0;

// Invalid values.
const INVALID_U8: u8 = 0xFF;
const INVALID_U16: u16 = 0xFFFF;
const INVALID_U32: u32 = 0xFFFF_FFFF;
const INVALID_I16: i16 = 0x7FFF;

// Local message numbers.
const LOCAL_FILE_ID: u8 = 0;
const LOCAL_DEVICE_INFO: u8 = 1;
const LOCAL_EVENT: u8 = 2;
const LOCAL_RECORD: u8 = 3;
const LOCAL_LAP: u8 = 4;
const LOCAL_SESSION: u8 = 5;
const LOCAL_ACTIVITY: u8 = 6;

/// One field value of a data message.
#[derive(Debug, Clone)]
enum Val {
    Enum(u8),
    U8(u8),
    U16(u16),
    U32(u32),
    I16(i16),
    /// Null-terminated on write.
    Str(Vec<u8>),
}

impl Val {
    fn base(&self) -> u8 {
        match self {
            Self::Enum(_) => base::ENUM,
            Self::U8(_) => base::UINT8,
            Self::U16(_) => base::UINT16,
            Self::U32(_) => base::UINT32,
            Self::I16(_) => base::SINT16,
            Self::Str(_) => base::STRING,
        }
    }

    fn size(&self) -> u8 {
        match self {
            Self::Enum(_) | Self::U8(_) => 1,
            Self::U16(_) | Self::I16(_) => 2,
            Self::U32(_) => 4,
            // Strings are cut to 254 bytes before they get here.
            Self::Str(s) => u8::try_from(s.len() + 1).unwrap_or(u8::MAX),
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Enum(v) | Self::U8(v) => out.push(*v),
            Self::U16(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::U32(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::I16(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::Str(s) => {
                out.extend_from_slice(s);
                out.push(0);
            }
        }
    }
}

/// Field definition: (field number, size, base type).
type FieldDef = (u8, u8, u8);

/// Writes messages, emitting a definition message whenever a local number gets a new layout.
struct Writer {
    out: Vec<u8>,
    defined: [Option<(u16, Vec<FieldDef>)>; 16],
}

impl Writer {
    fn new() -> Self {
        let mut out = Vec::with_capacity(4096);
        out.resize(HEADER_LEN, 0);
        Self {
            out,
            defined: Default::default(),
        }
    }

    fn message(&mut self, local: u8, global: u16, fields: &[(u8, Val)]) {
        let local = local & 0x0F;
        let defs: Vec<FieldDef> = fields
            .iter()
            .map(|(num, v)| (*num, v.size(), v.base()))
            .collect();
        let slot = &mut self.defined[usize::from(local)];
        if slot.as_ref() != Some(&(global, defs.clone())) {
            // Definition message: header, reserved, architecture (0 = little-endian), global
            // message number, field count, field definitions.
            self.out.push(0x40 | local);
            self.out.push(0);
            self.out.push(0);
            self.out.extend_from_slice(&global.to_le_bytes());
            // At most a few dozen fields per message here.
            self.out.push(u8::try_from(defs.len()).unwrap_or(u8::MAX));
            for (num, size, base) in &defs {
                self.out.extend_from_slice(&[*num, *size, *base]);
            }
            *slot = Some((global, defs));
        }
        self.out.push(local);
        for (_, v) in fields {
            v.write(&mut self.out);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let data_size = u32::try_from(self.out.len() - HEADER_LEN).unwrap_or(u32::MAX);
        let mut header = [0u8; HEADER_LEN];
        header[0] = 14;
        header[1] = PROTOCOL_VERSION;
        header[2..4].copy_from_slice(&PROFILE_VERSION.to_le_bytes());
        header[4..8].copy_from_slice(&data_size.to_le_bytes());
        header[8..12].copy_from_slice(b".FIT");
        let header_crc = crc16(&header[..12]);
        header[12..14].copy_from_slice(&header_crc.to_le_bytes());
        self.out[..HEADER_LEN].copy_from_slice(&header);
        let crc = crc16(&self.out);
        self.out.extend_from_slice(&crc.to_le_bytes());
        self.out
    }
}

/// Converts a Unix time in seconds to a FIT `date_time`.
///
/// # Errors
///
/// [`Error::TimeOutOfRange`] outside `DATE_TIME_MIN..=DATE_TIME_MAX`.
pub fn date_time(unix_s: i64) -> Result<u32, Error> {
    let fit = unix_s
        .checked_sub(FIT_EPOCH_UNIX_S)
        .ok_or(Error::TimeOutOfRange(unix_s))?;
    u32::try_from(fit)
        .ok()
        .filter(|v| (DATE_TIME_MIN..=DATE_TIME_MAX).contains(v))
        .ok_or(Error::TimeOutOfRange(unix_s))
}

/// `value * scale`, rounded, as an unsigned field with `max` the largest valid raw value.
/// Not a number: `None` (write the invalid value). Negative: 0. Above `max`: `max`.
fn scaled(value: f64, scale: f64, max: u32) -> Option<u32> {
    if value.is_nan() {
        return None;
    }
    let raw = (value * scale).round();
    if raw <= 0.0 {
        Some(0)
    } else if raw >= f64::from(max) {
        Some(max)
    } else {
        // In range 0..max by the checks above.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(raw as u32)
    }
}

fn u32_scaled(value: f64, scale: f64) -> Val {
    Val::U32(scaled(value, scale, INVALID_U32 - 1).unwrap_or(INVALID_U32))
}

fn u16_scaled(value: f64, scale: f64) -> Val {
    let raw = scaled(value, scale, u32::from(INVALID_U16 - 1));
    Val::U16(
        raw.and_then(|v| u16::try_from(v).ok())
            .unwrap_or(INVALID_U16),
    )
}

/// Grade, percent, scale 100, sint16: saturates at -327.68 and +327.66.
fn grade(value: Option<f64>) -> Val {
    let raw = match value {
        Some(v) if !v.is_nan() => {
            let r = (v * 100.0).round();
            if r <= f64::from(i16::MIN) {
                i16::MIN
            } else if r >= f64::from(INVALID_I16 - 1) {
                INVALID_I16 - 1
            } else {
                // In range by the checks above.
                #[allow(clippy::cast_possible_truncation)]
                let r = r as i16;
                r
            }
        }
        _ => INVALID_I16,
    };
    Val::I16(raw)
}

fn ms(value: u64) -> Val {
    Val::U32(
        u32::try_from(value)
            .unwrap_or(INVALID_U32 - 1)
            .min(INVALID_U32 - 1),
    )
}

fn u8_opt(value: Option<u8>) -> Val {
    Val::U8(value.map_or(INVALID_U8, |v| v.min(INVALID_U8 - 1)))
}

fn u16_opt(value: Option<u32>) -> Val {
    Val::U16(value.map_or(INVALID_U16, |v| {
        u16::try_from(v)
            .unwrap_or(INVALID_U16 - 1)
            .min(INVALID_U16 - 1)
    }))
}

/// Software version "major.minor[.patch]" as the `device_info` field (scale 100: 1.23 is 123).
/// Unparsable: invalid. Minor above 99: 99. Too large: saturates.
fn software_version(text: &str) -> u16 {
    let mut parts = text.trim().split('.');
    let major = parts.next().and_then(|p| p.parse::<u32>().ok());
    let minor = parts
        .next()
        .map_or(Some(0), |p| p.parse::<u32>().ok())
        .map(|m| m.min(99));
    match (major, minor) {
        (Some(major), Some(minor)) => {
            let raw = major.saturating_mul(100).saturating_add(minor);
            u16::try_from(raw)
                .unwrap_or(INVALID_U16 - 1)
                .min(INVALID_U16 - 1)
        }
        _ => INVALID_U16,
    }
}

/// UTF-8 text for a string field: no NUL bytes, at most 254 bytes, cut on a character boundary.
fn fit_string(text: &str) -> Vec<u8> {
    let mut out = String::new();
    for c in text.chars().filter(|&c| c != '\0') {
        if out.len() + c.len_utf8() > 254 {
            break;
        }
        out.push(c);
    }
    out.into_bytes()
}

fn sport_values(sport: Sport) -> (u8, u8) {
    match sport {
        Sport::TreadmillRun => (SPORT_RUNNING, SUB_SPORT_TREADMILL),
        Sport::TreadmillWalk => (SPORT_WALKING, SUB_SPORT_INDOOR_WALKING),
    }
}

const fn lap_trigger(trigger: LapTrigger) -> u8 {
    match trigger {
        LapTrigger::Manual => 0,
        LapTrigger::Time => 1,
        LapTrigger::Distance => 2,
        LapTrigger::SessionEnd => 7,
    }
}

/// Items written between the timer start and the final timer stop, in time order.
enum Item {
    Record(Record),
    TimerStop,
    TimerStart,
}

/// Encodes one run as a FIT activity file.
///
/// # Errors
///
/// [`Error::TimeOutOfRange`] if the start or any time of the run is outside the FIT `date_time`
/// range.
pub fn encode(activity: &Activity) -> Result<Vec<u8>, Error> {
    let start = date_time(activity.start_unix_s)?;
    let at = |t_ms: u64| -> Result<u32, Error> {
        let secs = i64::try_from(t_ms / 1000).unwrap_or(i64::MAX);
        date_time(activity.start_unix_s.saturating_add(secs))
    };
    let end = at(activity.total_elapsed_ms)?;
    let (sport, sub_sport) = sport_values(activity.sport);

    let mut w = Writer::new();

    w.message(
        LOCAL_FILE_ID,
        mesg::FILE_ID,
        &[
            (0, Val::Enum(FILE_ACTIVITY)),
            (1, Val::U16(MANUFACTURER_DEVELOPMENT)),
            (2, Val::U16(PRODUCT_ID)),
            (4, Val::U32(start)),
        ],
    );

    w.message(
        LOCAL_DEVICE_INFO,
        mesg::DEVICE_INFO,
        &[
            (253, Val::U32(start)),
            (0, Val::U8(DEVICE_INDEX_CREATOR)),
            (2, Val::U16(MANUFACTURER_DEVELOPMENT)),
            (4, Val::U16(PRODUCT_ID)),
            (
                5,
                Val::U16(software_version(&activity.device.software_version)),
            ),
            (27, Val::Str(fit_string(&activity.device.product_name))),
        ],
    );

    let event = |w: &mut Writer, ts: u32, event: u8, event_type: u8| {
        w.message(
            LOCAL_EVENT,
            mesg::EVENT,
            &[
                (253, Val::U32(ts)),
                (0, Val::Enum(event)),
                (1, Val::Enum(event_type)),
            ],
        );
    };

    event(&mut w, start, EVENT_TIMER, EVENT_TYPE_START);

    // Records and pause events in time order; at equal times the record comes first.
    let mut items: Vec<(u64, u8, Item)> = activity
        .sorted_records()
        .into_iter()
        .map(|r| (r.t_ms, 0, Item::Record(r)))
        .collect();
    let mut pauses: Vec<Pause> = activity.pauses.clone();
    pauses.sort_by_key(|p| p.start_ms);
    for p in pauses {
        items.push((p.start_ms, 1, Item::TimerStop));
        if p.end_ms < activity.total_elapsed_ms {
            items.push((p.end_ms.max(p.start_ms), 2, Item::TimerStart));
        }
    }
    items.sort_by_key(|(t, order, _)| (*t, *order));

    let any_hr = activity.records.iter().any(|r| r.heart_rate.is_some());
    let any_cadence = activity.records.iter().any(|r| r.cadence.is_some());
    let any_grade = activity
        .records
        .iter()
        .any(|r| r.incline_percent.is_some_and(|g| !g.is_nan()));

    for (t_ms, _, item) in items {
        let ts = at(t_ms)?;
        match item {
            Item::Record(r) => {
                let mut fields = vec![
                    (253, Val::U32(ts)),
                    (5, u32_scaled(r.distance_m, 100.0)),
                    (6, u16_scaled(r.speed_m_per_s, 1000.0)),
                    (73, u32_scaled(r.speed_m_per_s, 1000.0)),
                ];
                if any_hr {
                    fields.push((3, u8_opt(r.heart_rate)));
                }
                if any_cadence {
                    fields.push((4, u8_opt(r.cadence)));
                }
                if any_grade {
                    fields.push((9, grade(r.incline_percent)));
                }
                w.message(LOCAL_RECORD, mesg::RECORD, &fields);
            }
            Item::TimerStop => event(&mut w, ts, EVENT_TIMER, EVENT_TYPE_STOP),
            Item::TimerStart => event(&mut w, ts, EVENT_TIMER, EVENT_TYPE_START),
        }
    }

    event(&mut w, end, EVENT_TIMER, EVENT_TYPE_STOP);

    let laps = activity.laps_or_whole();
    for (index, lap) in laps.iter().enumerate() {
        let lap_start = at(lap.start_ms)?;
        let lap_end = at(lap.start_ms.saturating_add(lap.elapsed_ms))?;
        w.message(
            LOCAL_LAP,
            mesg::LAP,
            &[
                (
                    254,
                    Val::U16(u16::try_from(index).unwrap_or(INVALID_U16 - 1)),
                ),
                (253, Val::U32(lap_end)),
                (0, Val::Enum(EVENT_LAP)),
                (1, Val::Enum(EVENT_TYPE_STOP)),
                (2, Val::U32(lap_start)),
                (7, ms(lap.elapsed_ms)),
                (8, ms(lap.timer_ms)),
                (9, u32_scaled(lap.distance_m, 100.0)),
                (13, u16_scaled(lap.avg_speed_m_per_s, 1000.0)),
                (14, u16_scaled(lap.max_speed_m_per_s, 1000.0)),
                (15, u8_opt(lap.avg_heart_rate)),
                (16, u8_opt(lap.max_heart_rate)),
                (24, Val::Enum(lap_trigger(lap.trigger))),
                (25, Val::Enum(sport)),
                (39, Val::Enum(sub_sport)),
                (110, u32_scaled(lap.avg_speed_m_per_s, 1000.0)),
                (111, u32_scaled(lap.max_speed_m_per_s, 1000.0)),
            ],
        );
    }

    let avg_speed = activity.avg_speed_m_per_s();
    let max_speed = activity.max_speed_m_per_s();
    w.message(
        LOCAL_SESSION,
        mesg::SESSION,
        &[
            (254, Val::U16(0)),
            (253, Val::U32(end)),
            (0, Val::Enum(EVENT_SESSION)),
            (1, Val::Enum(EVENT_TYPE_STOP)),
            (2, Val::U32(start)),
            (5, Val::Enum(sport)),
            (6, Val::Enum(sub_sport)),
            (7, ms(activity.total_elapsed_ms)),
            (8, ms(activity.total_timer_ms)),
            (9, u32_scaled(activity.total_distance_m, 100.0)),
            (11, u16_opt(activity.calories_kcal)),
            (14, u16_scaled(avg_speed, 1000.0)),
            (15, u16_scaled(max_speed, 1000.0)),
            (16, u8_opt(activity.avg_heart_rate)),
            (17, u8_opt(activity.max_heart_rate)),
            (22, u16_opt(activity.total_ascent_m)),
            (25, Val::U16(0)),
            (
                26,
                Val::U16(u16::try_from(laps.len()).unwrap_or(INVALID_U16 - 1)),
            ),
            (28, Val::Enum(SESSION_TRIGGER_ACTIVITY_END)),
            (124, u32_scaled(avg_speed, 1000.0)),
            (125, u32_scaled(max_speed, 1000.0)),
        ],
    );

    // local_timestamp: local_date_time = UTC date_time + offset; invalid if the offset is
    // unknown or the sum leaves the u32 range.
    let local = activity
        .utc_offset_s
        .and_then(|off| u32::try_from(i64::from(end) + i64::from(off)).ok())
        .filter(|&v| v != INVALID_U32)
        .unwrap_or(INVALID_U32);
    w.message(
        LOCAL_ACTIVITY,
        mesg::ACTIVITY,
        &[
            (253, Val::U32(end)),
            (0, ms(activity.total_timer_ms)),
            (1, Val::U16(1)),
            (2, Val::Enum(ACTIVITY_TYPE_MANUAL)),
            (3, Val::Enum(EVENT_ACTIVITY)),
            (4, Val::Enum(EVENT_TYPE_STOP)),
            (5, Val::U32(local)),
        ],
    );

    Ok(w.finish())
}

#[cfg(test)]
mod tests;
