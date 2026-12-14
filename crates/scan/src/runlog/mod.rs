//! The session log: what the treadmill and the heart-rate sensor report, what the app sends,
//! and what the app decided in between, as JSON Lines for troubleshooting.
//!
//! This module only describes, writes and reads records. It has no access to a transport and
//! cannot send anything to a machine; the app feeds it copies of what passed.
//!
//! # Format, `version` 1
//!
//! One JSON object per line, keys sorted, `\n` after every line. Every object carries the
//! envelope shared with the dev tool's log (`fennecpace-dev`):
//!
//! ```text
//! t_ms    integer, milliseconds on a monotonic clock since the log started
//! type    string, the record type
//! ```
//!
//! The first record is `log_start`, the only one with a wall-clock time (`wall_ms`, Unix
//! milliseconds). The last one is `log_end`, unless the app was killed. The log is a session
//! log: it also covers scanning and connecting outside a run, so no record assumes a run is
//! active. Speeds and inclines are raw FTMS units (`*_raw`: speed 0.01 km/h, incline 0.1 %).
//! Characteristics are named `0x2acd` for 16-bit UUIDs, else the full UUID ([`char_text`]).
//!
//! Record types are [`Record`]'s variants, `type` is the snake-case variant name. A reader skips
//! types and fields it does not know, so new types and optional fields can be added within a
//! version. A change that old readers would misread raises [`VERSION`].
//!
//! No Bluetooth address or platform device id is ever written: error texts from the link are
//! scrubbed with [`crate::privacy::scrub_addresses`] by [`scrub`] before they go in.

mod files;
mod reader;
mod record;
mod writer;

#[cfg(test)]
mod tests;

pub use files::{
    FILE_PREFIX, FILE_SUFFIX, Limits, Retention, file_name, purge, retain_newest, started_at,
};
pub use reader::{Entry, ReadError, RunLogReader};
pub use record::{
    Axis, CommandFailed, Context, ControlSettings, DeviceInfo, DeviceKind, Gap, Gate, GateAnswer,
    HrSource, Intent, IntentSource, Limit, Link, LinkEvent, LogEnd, LogStart, MachineInfo, Note,
    RampStep, RangeRaw, Record, Refused, Resolved, Run, RunEvent, RunKind, RunSetup, Rx, RxSource,
    Sample, Step, Stop, Target, Tx, TxOp, TxResult, WorkoutInfo, WorkoutStep,
};
pub use writer::{DEFAULT_BOUND, DEFAULT_RESERVE, RunLogWriter, WriteOutcome};

use serde_json::{Map, Value};

/// Value of `log_start.format`.
pub const FORMAT: &str = "fennecpace-runlog";

/// Format version this module writes and the highest it reads.
pub const VERSION: u32 = 1;

/// One envelope line without the trailing newline: `t_ms`, `type`, then the fields of
/// `fields`, keys sorted. `fields` should be an object; a field named `t_ms` or `type` in it is
/// ignored. `null` adds nothing, any other value is stored under `value`.
///
/// This is the dev tool's line format; [`RunLogWriter`] builds its lines the same way.
#[must_use]
pub fn envelope(t_ms: i64, kind: &str, fields: Value) -> String {
    let mut object = Map::new();
    object.insert("t_ms".to_owned(), Value::from(t_ms));
    object.insert("type".to_owned(), Value::from(kind));
    match fields {
        Value::Object(map) => {
            for (k, v) in map {
                object.entry(k).or_insert(v);
            }
        }
        Value::Null => {}
        other => {
            object.insert("value".to_owned(), other);
        }
    }
    Value::Object(object).to_string()
}

/// A characteristic as written in records: `0x2acd` for a UUID on the Bluetooth base UUID,
/// else the full hyphenated UUID.
#[must_use]
pub fn char_text(uuid: u128) -> String {
    crate::names::short_text(uuid).unwrap_or_else(|| crate::names::uuid_text(uuid))
}

/// Reads back what [`char_text`] wrote. `None` for anything else.
#[must_use]
pub fn char_uuid(text: &str) -> Option<u128> {
    if let Some(short) = text.strip_prefix("0x") {
        if short.len() != 4 {
            return None;
        }
        let short = u16::from_str_radix(short, 16).ok()?;
        return Some(fennecpace_ftms::uuid::expand(short));
    }
    if text.len() != 36 {
        return None;
    }
    let hex: String = text.chars().filter(|&c| c != '-').collect();
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok()
}

/// Reads back a `hex` field: lower- or upper-case hex digits, two per octet, no separators.
/// `None` for an odd length or any other character. An empty text is an empty value.
#[must_use]
pub fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).ok()?;
            if !pair.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            u8::from_str_radix(pair, 16).ok()
        })
        .collect()
}

/// An error or free text made safe for the log: Bluetooth addresses and device ids removed.
#[must_use]
pub fn scrub(text: &str) -> String {
    crate::privacy::scrub_addresses(text)
}
