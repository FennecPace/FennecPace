//! The binary layout of a data set: the settings (with the pace and heart-rate zones in them)
//! and the saved workouts, before DEFLATE. Nobody reads it but the app: no field names, no
//! text but the user's own names and notes.
//!
//! # Primitives
//!
//! - `u8`: one byte.
//! - `var`: an unsigned LEB128 integer: seven bits a byte, low first, the top bit set on every
//!   byte but the last. One spelling only: no trailing zero bytes, nothing beyond the type's
//!   range.
//! - `zig`: a signed integer as a `var` of its zigzag form (0, -1, 1, -2 … as 0, 1, 2, 3 …).
//! - `str`: a `var` byte length (at most [`MAX_TEXT`]), then that many bytes of UTF-8.
//! - `id`: 16 bytes, a 128-bit id, most significant byte first.
//! - `key`: a `u8`: 1 to n for entry n of a table fixed in this module (the keys are stable and
//!   never renamed), or 0 followed by a `str` for a key the table does not hold (a newer
//!   app's, kept as the settings file keeps it).
//!
//! # Layout, version 1
//!
//! ```text
//! u8    layout version: 1
//! settings:
//!   var   settings version (the settings file's `version`; migrations apply as at start)
//!   u8    enums: bit 0 units (metric, imperial), bits 1-2 auto lap (off, 1 km, 1 mile,
//!         custom), bits 3-4 density (auto, touch, compact), bits 5-6 volume (quiet, normal,
//!         loud); bit 7 zero
//!   var   switches, bit n set = on: 0 lap sound, 1 auto lap in workouts, 2 countdown beeps,
//!         3 sounds, 4 voice cues, 5-9 voice messages (connection lost, next step, step start,
//!         end of workout, treadmill changes), 10 keep screen on, 11 gentle stop, 12 FIT
//!         export on finish, 13 ramp lead, 14 heart-rate sensors, 15 heart-rate zones,
//!         16 record logs, 17 workout profile collapsed, 18 foot pod, 19 check for updates;
//!         no other bit
//!   var   custom auto lap, metres
//!   var   speed cap, 0.01 km/h        zig   incline cap, 0.1 %        var   ramp rate
//!   key   voice                                                       (table VOICES)
//!   var   n, then n × key: features switched on                       (table FEATURES)
//!   var   n, then n × key: preview features switched off              (table FEATURES)
//!   var   maximum heart rate
//!   u8    0, or 1 followed by 5 × var: the lows of heart-rate zones 1 to 5
//!   u8    thresholds: bit 0 pace, bit 1 heart rate; no other bit
//!   var   threshold pace, s/km (if bit 0)       var   threshold heart rate (if bit 1)
//!   var   the id the next own pace zone gets
//!   u8    bit n set: built-in zone n (table ZONES) has a name of its own
//!   8 ×   built-in zone, in table order: str name (if its bit is set), var slow end (s/km),
//!         var slow minus fast end
//!   var   n, then n × own zone: var id, str name, var slow end, var slow minus fast end
//!   var   n, then n × var: quick speed buttons, 0.01 km/h
//!   var   n, then n × zig: quick incline buttons, 0.1 %
//! workouts:
//!   var   n, then n × workout:
//!     id    the workout's id
//!     str   name
//!     var   n, then n × block:
//!       u8    bit 7 clear: a step whose header is this byte (below)
//!             bit 7 set: a repeat; bit 0 skip the last recovery; bits 1-6 zero; then
//!             var rounds (≥ 1), var n, then n × step (each with its own header byte)
//!             bits 7 and 6 set: an outer group (since 0.4.0); bit 0 skip the last recovery;
//!             bits 1-5 zero; then var rounds (≥ 1), var n, then n × block, none of them an
//!             outer group. A release before 0.4.0 refuses a set with one as unreadable (a
//!             repeat with unknown bits) and takes nothing from it.
//! step:
//!   u8    header: bits 0-2 kind (warm-up, work, recover, cool-down, other), bits 3-4 end
//!         (0 time in whole seconds, 1 time in ms, 2 distance, 3 open), bit 5 incline,
//!         bit 6 note, bit 7 zero
//!   var   seconds, ms or metres (unless open)
//!   u8    target: 0 keep, 1 pace (var s/km), 2 speed (var 0.01 km/h), 3 speed (var
//!         0.1 km/h), 4 named pace (id), 5 own pace zone (var zone id, var 0.01 km/h ≥ 1),
//!         6 no target (since 0.4.3; an earlier release refuses the set as unreadable),
//!         7 a route (since 0.4.3, as above): var length, then the text of `Route::encode`,
//!         then the step's target byte as usual,
//!         16 + n built-in pace zone n of table ZONES (var 0.01 km/h ≥ 1)
//!   zig   incline, 0.1 % (if bit 5)          str   note (if bit 6)
//! ```
//!
//! Nothing may follow. Settings that belong to the device are not carried: the agreement to the
//! safety notice, the heart-rate sensor last connected and the pinning of the app. Nor is the
//! gentle stop speed, which is newer than this layout. The receiver keeps its own.
//!
//! Values that equal a default are not left out (but for the names of the built-in pace
//! zones): a default changes between versions (the speed cap did), and a receiver would then
//! take its own default for the sender's value without a word.
//!
//! # Layout, version 2: workouts alone
//!
//! ```text
//! u8    layout version: 2
//! var   n ≥ 1, then n × workout: as in version 1, without the id (str name, var n blocks …)
//! ```
//!
//! No settings, no zones, no ids: the receiver adds the workouts as a workout file's import
//! does, each with a new id. The layout version is the marker: release 0.2.1 reads version 1
//! only and refuses this one with "the codes come from a newer FennecPace (data version 2);
//! update the app on this device first", so it never reads workouts alone as a whole data
//! set (that would replace its settings with defaults). The link is the same for both.
//!
//! # Reading
//!
//! Every length is checked against the bytes left before anything is allocated, every enum
//! and table value against its range, every integer against its type; a layout version other
//! than 1 or 2 is refused with its own reason. The settings are repaired as at every start
//! ([`Settings::sanitized`]), the pace zones read by the settings file's own lenient rules
//! ([`PaceZones::from_wire`]), the workouts checked as the workouts file is (rounds ≥ 1, a
//! zone step with a speed, no id twice).

use std::collections::HashSet;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use fennecpace_core::units::{Distance, Incline, Pace, Speed};
use fennecpace_core::workout::model::{
    Block, DEFAULT_WALKING_SPEED, OuterRepeat, PaceId, Repeat, Step, StepEnd, StepKind, Target,
    Workout, WorkoutId,
};
use fennecpace_core::workout::route::Route;
use fennecpace_core::workout::zones::{ZoneId, ZoneKey, ZoneRef};

use crate::model::pace_zones::{PaceZones, WireZone};
use crate::model::settings::{DEFAULT_GENTLE_STOP_SPEED, DEFAULT_INCLINE_STEP, Settings};
use crate::model::types::{AutoLapChoice, Density, Units, Volume};
use crate::model::voice::VoiceMessages;
use crate::model::voices::VoiceChoice;
use crate::model::zones::HrZones;
use crate::zwo::Race;

/// The layout of everything: settings and workouts. Release 0.2.1 reads this one only.
pub const VERSION: u8 = 1;

/// The layout of workouts alone. Release 0.2.1 refuses it as a set from a newer version
/// ([`decode_everything`]), so it never takes it for the settings and workouts it replaces.
pub const VERSION_WORKOUTS: u8 = 2;

/// Longest text read: a name or a note, or a key.
pub const MAX_TEXT: usize = 4096;

/// Longest text of a route read: more than a route of the most points takes.
const MAX_ROUTE_TEXT: usize = 64 * 1024;

/// In place of a step's target byte: a route comes first.
const ROUTE: u8 = 7;

/// The feature keys of the table, in its fixed order (1 = the first).
const FEATURES: [&str; 13] = [
    "simulated-treadmill",
    "ramp-lead",
    "heart-rate-zones",
    "heart-rate-sensor",
    "machine-check",
    "run-log",
    "keep-screen-on",
    "quick-button-editor",
    "voice-cues",
    "foot-pod",
    "phone-transfer",
    "workout-sharing",
    "pace-zones",
];

/// The voice keys of the table, in its fixed order.
const VOICES: [&str; 10] = [
    "kathleen", "linda", "kristin", "cori", "joe", "mike", "john", "norman", "bryce", "system",
];

/// The built-in pace zone keys, in the table's fixed order.
const ZONES: [&str; 8] = [
    "recovery",
    "easy",
    "steady",
    "tempo",
    "threshold",
    "interval",
    "repetition",
    "sprint",
];

/// Why bytes are not a data set of this layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    /// A layout version this app does not know.
    Version(u8),
    /// The bytes break the layout: where and how, in plain words.
    Broken(&'static str),
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Version(v) => write!(
                f,
                "the codes come from a newer FennecPace (data version {v}); update the app on \
                 this device first"
            ),
            Self::Broken(why) => write!(f, "the codes hold no readable data ({why})"),
        }
    }
}

type Read<T> = Result<T, CodecError>;

// ------------------------------------------------------------------------------------ writing

struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, b: u8) {
        self.0.push(b);
    }

    fn var(&mut self, mut n: u128) {
        loop {
            let low = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                self.0.push(low);
                return;
            }
            self.0.push(low | 0x80);
        }
    }

    fn zig(&mut self, n: i64) {
        let z = (n << 1) ^ (n >> 63);
        self.var(u128::from(z.cast_unsigned()));
    }

    fn str(&mut self, text: &str) {
        self.var(text.len() as u128);
        self.0.extend_from_slice(text.as_bytes());
    }

    fn id(&mut self, id: u128) {
        self.0.extend_from_slice(&id.to_be_bytes());
    }

    fn key(&mut self, table: &[&str], key: &str) {
        match table.iter().position(|k| *k == key) {
            Some(i) => self.u8(u8::try_from(i + 1).unwrap_or(0)),
            None => {
                self.u8(0);
                self.str(key);
            }
        }
    }
}

/// The bytes of a data set: the settings (without the two of the device) and the workouts.
#[must_use]
pub fn encode(settings: &Settings, workouts: &[Workout]) -> Vec<u8> {
    let mut out = Out(Vec::with_capacity(256 + 64 * workouts.len()));
    out.u8(VERSION);
    write_settings(&mut out, settings);
    write_workouts(&mut out, workouts, true);
    out.0
}

/// The bytes of a set of workouts alone ([`VERSION_WORKOUTS`]): no settings, no ids.
#[must_use]
pub fn encode_workouts(workouts: &[Workout]) -> Vec<u8> {
    let mut out = Out(Vec::with_capacity(1 + 48 * workouts.len()));
    out.u8(VERSION_WORKOUTS);
    write_workouts(&mut out, workouts, false);
    out.0
}

/// The workouts block alone, to measure it.
#[cfg(test)]
#[must_use]
pub fn workouts_block(workouts: &[Workout]) -> Vec<u8> {
    let mut out = Out(Vec::new());
    write_workouts(&mut out, workouts, true);
    out.0
}

/// The workouts block; `ids`: each workout with its id (a data set), or without (a set of
/// workouts alone, whose receiver gives each a new one).
fn write_workouts(out: &mut Out, workouts: &[Workout], ids: bool) {
    out.var(workouts.len() as u128);
    for workout in workouts {
        if ids {
            out.id(workout.id.as_u128());
        }
        out.str(&workout.name);
        write_blocks(out, &workout.blocks);
    }
}

/// Header bit of a group, and beside it the bit of an outer group.
const GROUP: u8 = 0x80;
const OUTER: u8 = 0x40;

fn write_blocks(out: &mut Out, blocks: &[Block]) {
    out.var(blocks.len() as u128);
    for block in blocks {
        match block {
            Block::Step(step) => write_step(out, step),
            Block::Repeat(repeat) => {
                out.u8(GROUP | u8::from(repeat.skip_last_recovery));
                out.var(u128::from(repeat.count.get()));
                out.var(repeat.steps.len() as u128);
                for step in &repeat.steps {
                    write_step(out, step);
                }
            }
            Block::Outer(outer) => {
                out.u8(GROUP | OUTER | u8::from(outer.skip_last_recovery));
                out.var(u128::from(outer.count.get()));
                write_blocks(out, &outer.blocks);
            }
        }
    }
}

fn write_settings(out: &mut Out, settings: &Settings) {
    // Every field named: a new one does not compile until it has its place in the layout.
    let Settings {
        version,
        units,
        auto_lap,
        auto_lap_custom_m,
        lap_sound,
        auto_lap_in_workouts,
        countdown_beeps,
        sounds,
        volume,
        voice_cues,
        voice,
        voice_messages,
        keep_screen_on,
        // Belongs to the device, and an older app refuses a switch it does not know.
        pin_app: _,
        gentle_stop,
        // Not in the layout, which an older app reads to its last byte.
        gentle_stop_speed: _,
        incline_step: _,
        zwo_workouts: _,
        map_pictures: _,
        zwo_race: _,
        zwo_paces: _,
        export_fit_on_finish,
        density,
        cap_speed,
        cap_incline,
        ramp_rate,
        ramp_lead,
        features,
        features_off,
        hr_sensor: _,
        heart_rate_sensors,
        heart_rate_zones,
        hr_zones,
        pace_zones,
        record_logs,
        quick_speeds,
        quick_inclines,
        workout_profile_collapsed,
        foot_pod,
        check_updates,
        safety_notice: _,
    } = settings;
    out.var(u128::from(*version));
    let units = match units {
        Units::Metric => 0,
        Units::Imperial => 1,
    };
    let auto_lap = match auto_lap {
        AutoLapChoice::Off => 0,
        AutoLapChoice::OneKm => 1,
        AutoLapChoice::OneMile => 2,
        AutoLapChoice::Custom => 3,
    };
    let density = match density {
        Density::Auto => 0,
        Density::Touch => 1,
        Density::Compact => 2,
    };
    let volume = match volume {
        Volume::Quiet => 0,
        Volume::Normal => 1,
        Volume::Loud => 2,
    };
    out.u8(units | auto_lap << 1 | density << 3 | volume << 5);
    let VoiceMessages {
        connection_lost,
        next_step,
        step_start,
        end_of_workout,
        treadmill_changes,
    } = voice_messages;
    let switches = [
        *lap_sound,
        *auto_lap_in_workouts,
        *countdown_beeps,
        *sounds,
        *voice_cues,
        *connection_lost,
        *next_step,
        *step_start,
        *end_of_workout,
        *treadmill_changes,
        *keep_screen_on,
        *gentle_stop,
        *export_fit_on_finish,
        *ramp_lead,
        *heart_rate_sensors,
        *heart_rate_zones,
        *record_logs,
        *workout_profile_collapsed,
        *foot_pod,
        *check_updates,
    ];
    out.var(
        switches
            .iter()
            .enumerate()
            .fold(0, |bits, (i, on)| bits | u128::from(*on) << i),
    );
    out.var(u128::from(*auto_lap_custom_m));
    out.var(u128::from(*cap_speed));
    out.zig(i64::from(*cap_incline));
    out.var(u128::from(*ramp_rate));
    out.key(&VOICES, voice.key());
    for list in [features, features_off] {
        out.var(list.len() as u128);
        for key in list {
            out.key(&FEATURES, key);
        }
    }
    let HrZones { max, custom } = hr_zones;
    out.var(u128::from(*max));
    match custom {
        None => out.u8(0),
        Some(lows) => {
            out.u8(1);
            for low in lows {
                out.var(u128::from(*low));
            }
        }
    }
    write_pace_zones(out, pace_zones);
    out.var(quick_speeds.len() as u128);
    for speed in quick_speeds {
        out.var(u128::from(*speed));
    }
    out.var(quick_inclines.len() as u128);
    for incline in quick_inclines {
        out.zig(i64::from(*incline));
    }
}

fn write_pace_zones(out: &mut Out, zones: &PaceZones) {
    let pace = zones.threshold_pace();
    let hr = zones.threshold_hr();
    out.u8(u8::from(pace.is_some()) | u8::from(hr.is_some()) << 1);
    if let Some(pace) = pace {
        out.var(u128::from(pace.secs_per_km()));
    }
    if let Some(hr) = hr {
        out.var(u128::from(hr));
    }
    let (list, next_id) = zones.to_wire();
    out.var(next_id);
    let builtin = |key: &str| list.iter().find(|z| z.key.is_some_and(|k| k.key() == key));
    let named = ZONES.iter().enumerate().fold(0_u8, |bits, (i, key)| {
        bits | u8::from(builtin(key).is_some_and(|z| z.name.is_some())) << i
    });
    out.u8(named);
    for key in ZONES {
        // Every built-in zone is in the list; a missing one would be a bug, written as 0.
        let (name, slow, fast) =
            builtin(key).map_or((None, 0, 0), |z| (z.name.as_deref(), z.slow, z.fast));
        if let Some(name) = name {
            out.str(name);
        }
        out.var(u128::from(slow));
        out.var(u128::from(slow.saturating_sub(fast)));
    }
    let own: Vec<&WireZone> = list.iter().filter(|z| z.key.is_none()).collect();
    out.var(own.len() as u128);
    for zone in own {
        out.var(zone.id);
        out.str(zone.name.as_deref().unwrap_or(""));
        out.var(u128::from(zone.slow));
        out.var(u128::from(zone.slow.saturating_sub(zone.fast)));
    }
}

fn write_step(out: &mut Out, step: &Step) {
    let kind = match step.kind {
        StepKind::Warmup => 0,
        StepKind::Work => 1,
        StepKind::Recover => 2,
        StepKind::Cooldown => 3,
        StepKind::Other => 4,
    };
    let (end, value) = match step.end {
        StepEnd::Time(t) if t.subsec_nanos() == 0 => (0, u128::from(t.as_secs())),
        StepEnd::Time(t) => (1, t.as_millis()),
        StepEnd::Distance(d) => (2, u128::from(d.metres())),
        StepEnd::Open => (3, 0),
    };
    out.u8(kind
        | end << 3
        | u8::from(step.incline.is_some()) << 5
        | u8::from(step.note.is_some()) << 6);
    if end != 3 {
        out.var(value);
    }
    if let Some(route) = &step.route {
        out.u8(ROUTE);
        out.str(&route.encode());
    }
    match step.target {
        Target::Keep => out.u8(0),
        Target::NoTarget { .. } => out.u8(6),
        Target::Pace(p) => {
            out.u8(1);
            out.var(u128::from(p.secs_per_km()));
        }
        Target::Speed(s) if s.centi_kmh() % 10 == 0 => {
            out.u8(3);
            out.var(u128::from(s.centi_kmh() / 10));
        }
        Target::Speed(s) => {
            out.u8(2);
            out.var(u128::from(s.centi_kmh()));
        }
        Target::Named(id) => {
            out.u8(4);
            out.id(id.as_u128());
        }
        Target::Zone { zone, speed } => {
            match zone {
                ZoneRef::Custom(id) => {
                    out.u8(5);
                    out.var(id.as_u128());
                }
                ZoneRef::Builtin(key) => {
                    let at = ZONES.iter().position(|k| *k == key.key()).unwrap_or(0);
                    out.u8(16 + u8::try_from(at).unwrap_or(0));
                }
            }
            out.var(u128::from(speed.centi_kmh()));
        }
    }
    if let Some(incline) = step.incline {
        out.zig(i64::from(incline.deci_percent()));
    }
    if let Some(note) = &step.note {
        out.str(note);
    }
}

// ------------------------------------------------------------------------------------ reading

struct In<'a> {
    bytes: &'a [u8],
}

impl<'a> In<'a> {
    fn u8(&mut self) -> Read<u8> {
        let (&first, rest) = self
            .bytes
            .split_first()
            .ok_or(CodecError::Broken("it ends too early"))?;
        self.bytes = rest;
        Ok(first)
    }

    fn take(&mut self, n: usize) -> Read<&'a [u8]> {
        if n > self.bytes.len() {
            return Err(CodecError::Broken("it ends too early"));
        }
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Ok(head)
    }

    /// A `var` of at most `bits` bits, spelt with no byte more than it needs.
    fn var_bits(&mut self, bits: u32) -> Read<u128> {
        let mut n: u128 = 0;
        let mut shift = 0_u32;
        loop {
            let byte = self.u8()?;
            let low = u128::from(byte & 0x7f);
            if shift >= bits {
                return Err(CodecError::Broken("a number out of range"));
            }
            let room = bits - shift;
            if room < 7 && low >> room != 0 {
                return Err(CodecError::Broken("a number out of range"));
            }
            n |= low << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if byte == 0 && shift > 7 {
                    return Err(CodecError::Broken("a number spelt with extra bytes"));
                }
                return Ok(n);
            }
        }
    }

    fn u16(&mut self) -> Read<u16> {
        u16::try_from(self.var_bits(16)?).map_err(|_| CodecError::Broken("a number out of range"))
    }

    fn u32(&mut self) -> Read<u32> {
        u32::try_from(self.var_bits(32)?).map_err(|_| CodecError::Broken("a number out of range"))
    }

    fn u64(&mut self) -> Read<u64> {
        u64::try_from(self.var_bits(64)?).map_err(|_| CodecError::Broken("a number out of range"))
    }

    fn i16(&mut self) -> Read<i16> {
        let z = self.u16()?;
        Ok(((z >> 1) as i16) ^ -((z & 1) as i16))
    }

    /// A count of things that take at least one byte each: never more than the bytes left.
    fn count(&mut self) -> Read<usize> {
        let n = usize::try_from(self.u32()?).map_err(|_| CodecError::Broken("a count"))?;
        if n > self.bytes.len() {
            return Err(CodecError::Broken("a count larger than the data"));
        }
        Ok(n)
    }

    fn str(&mut self) -> Read<String> {
        self.text(MAX_TEXT)
    }

    fn text(&mut self, most: usize) -> Read<String> {
        let len = self.count()?;
        if len > most {
            return Err(CodecError::Broken("a text too long"));
        }
        String::from_utf8(self.take(len)?.to_vec())
            .map_err(|_| CodecError::Broken("a text that is not UTF-8"))
    }

    fn id(&mut self) -> Read<u128> {
        let bytes: [u8; 16] = self
            .take(16)?
            .try_into()
            .map_err(|_| CodecError::Broken("an id"))?;
        Ok(u128::from_be_bytes(bytes))
    }

    fn key(&mut self, table: &[&str]) -> Read<String> {
        match usize::from(self.u8()?) {
            0 => self.str(),
            n => table
                .get(n - 1)
                .map(|k| (*k).to_owned())
                .ok_or(CodecError::Broken("an unknown table entry")),
        }
    }
}

/// What a set of codes holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataSet {
    /// Everything ([`VERSION`]): the settings and the workouts, each workout with its id.
    Everything(Box<Settings>, Vec<Workout>),
    /// Workouts alone ([`VERSION_WORKOUTS`]): name and blocks of each, in the sender's order.
    Workouts(Vec<(String, Vec<Block>)>),
}

/// Reads the bytes of a set: by its first byte, everything ([`decode_everything`]) or
/// workouts alone.
///
/// # Errors
///
/// Another layout version, or bytes that break the layout anywhere.
pub fn decode(bytes: &[u8]) -> Read<DataSet> {
    match bytes.first() {
        Some(&VERSION_WORKOUTS) => decode_workouts(bytes).map(DataSet::Workouts),
        _ => decode_everything(bytes)
            .map(|(settings, workouts)| DataSet::Everything(Box::new(settings), workouts)),
    }
}

/// Reads the bytes of a data set: settings repaired as at start, workouts checked. This is
/// the reader of release 0.2.1 (`codec::decode` there), unchanged: it takes layout version
/// [`VERSION`] only and refuses any other first byte with [`CodecError::Version`], a set of
/// workouts alone ([`VERSION_WORKOUTS`]) too.
///
/// # Errors
///
/// Another layout version, or bytes that break the layout anywhere.
pub fn decode_everything(bytes: &[u8]) -> Read<(Settings, Vec<Workout>)> {
    let mut r = In { bytes };
    let version = r.u8()?;
    if version != VERSION {
        return Err(CodecError::Version(version));
    }
    let settings = read_settings(&mut r)?;
    let n = r.count()?;
    let mut workouts = Vec::new();
    let mut ids = HashSet::new();
    for _ in 0..n {
        let id = r.id()?;
        if !ids.insert(id) {
            return Err(CodecError::Broken("two workouts with one id"));
        }
        let name = r.str()?;
        workouts.push(Workout {
            id: WorkoutId::from_u128(id),
            name,
            blocks: read_blocks(&mut r)?,
        });
    }
    if !r.bytes.is_empty() {
        return Err(CodecError::Broken("bytes after the end"));
    }
    Ok((settings, workouts))
}

/// Reads the bytes of a set of workouts alone: at least one workout, nothing after them.
fn decode_workouts(bytes: &[u8]) -> Read<Vec<(String, Vec<Block>)>> {
    let mut r = In { bytes };
    if r.u8()? != VERSION_WORKOUTS {
        return Err(CodecError::Broken("not a set of workouts"));
    }
    let n = r.count()?;
    if n == 0 {
        return Err(CodecError::Broken("a set of workouts without a workout"));
    }
    let mut workouts = Vec::new();
    for _ in 0..n {
        let name = r.str()?;
        workouts.push((name, read_blocks(&mut r)?));
    }
    if !r.bytes.is_empty() {
        return Err(CodecError::Broken("bytes after the end"));
    }
    Ok(workouts)
}

/// The blocks of one workout: a count, then each step or group.
fn read_blocks(r: &mut In<'_>) -> Read<Vec<Block>> {
    read_level(r, false)
}

/// The blocks of a workout (`inside` unset) or of an outer group.
fn read_level(r: &mut In<'_>, inside: bool) -> Read<Vec<Block>> {
    let blocks = r.count()?;
    let mut list = Vec::new();
    for _ in 0..blocks {
        let head = r.u8()?;
        if head & GROUP == 0 {
            list.push(Block::Step(read_step(r, head)?));
            continue;
        }
        if head & !1 == GROUP | OUTER {
            if inside {
                return Err(CodecError::Broken("an outer group in an outer group"));
            }
            let count =
                NonZeroU16::new(r.u16()?).ok_or(CodecError::Broken("a repeat count of 0"))?;
            list.push(Block::Outer(OuterRepeat {
                count,
                blocks: read_level(r, true)?,
                skip_last_recovery: head & 1 == 1,
            }));
            continue;
        }
        if head & 0x7e != 0 {
            return Err(CodecError::Broken("a repeat with unknown bits"));
        }
        let count = NonZeroU16::new(r.u16()?).ok_or(CodecError::Broken("a repeat count of 0"))?;
        let steps = r.count()?;
        let mut list_steps = Vec::new();
        for _ in 0..steps {
            let head = r.u8()?;
            list_steps.push(read_step(r, head)?);
        }
        list.push(Block::Repeat(Repeat {
            count,
            steps: list_steps,
            skip_last_recovery: head & 1 == 1,
        }));
    }
    Ok(list)
}

fn read_settings(r: &mut In<'_>) -> Read<Settings> {
    let version = r.u32()?;
    let enums = r.u8()?;
    let units = match enums & 1 {
        0 => Units::Metric,
        _ => Units::Imperial,
    };
    let auto_lap = match enums >> 1 & 3 {
        0 => AutoLapChoice::Off,
        1 => AutoLapChoice::OneKm,
        2 => AutoLapChoice::OneMile,
        _ => AutoLapChoice::Custom,
    };
    let density = match enums >> 3 & 3 {
        0 => Density::Auto,
        1 => Density::Touch,
        2 => Density::Compact,
        _ => return Err(CodecError::Broken("an unknown density")),
    };
    let volume = match enums >> 5 & 3 {
        0 => Volume::Quiet,
        1 => Volume::Normal,
        2 => Volume::Loud,
        _ => return Err(CodecError::Broken("an unknown volume")),
    };
    if enums & 0x80 != 0 {
        return Err(CodecError::Broken("unknown settings bits"));
    }
    let switches = r.u32()?;
    if switches >> 20 != 0 {
        return Err(CodecError::Broken("unknown switches"));
    }
    let on = |n: u32| switches >> n & 1 == 1;
    let auto_lap_custom_m = r.u32()?;
    let cap_speed = r.u16()?;
    let cap_incline = r.i16()?;
    let ramp_rate = r.u16()?;
    // An unknown voice is the default, as in the settings file.
    let voice = VoiceChoice::from_key(&r.key(&VOICES)?).unwrap_or_default();
    let mut lists = [Vec::new(), Vec::new()];
    for list in &mut lists {
        for _ in 0..r.count()? {
            list.push(r.key(&FEATURES)?);
        }
    }
    let [features, features_off] = lists;
    let max = r.u16()?;
    let custom = match r.u8()? {
        0 => None,
        1 => Some([r.u16()?, r.u16()?, r.u16()?, r.u16()?, r.u16()?]),
        _ => return Err(CodecError::Broken("heart-rate zones")),
    };
    let pace_zones = read_pace_zones(r)?;
    let mut quick_speeds = Vec::new();
    for _ in 0..r.count()? {
        quick_speeds.push(r.u16()?);
    }
    let mut quick_inclines = Vec::new();
    for _ in 0..r.count()? {
        quick_inclines.push(r.i16()?);
    }
    Ok(Settings {
        version,
        units,
        auto_lap,
        auto_lap_custom_m,
        lap_sound: on(0),
        auto_lap_in_workouts: on(1),
        countdown_beeps: on(2),
        sounds: on(3),
        volume,
        voice_cues: on(4),
        voice,
        voice_messages: VoiceMessages {
            connection_lost: on(5),
            next_step: on(6),
            step_start: on(7),
            end_of_workout: on(8),
            treadmill_changes: on(9),
        },
        keep_screen_on: on(10),
        pin_app: false,
        gentle_stop: on(11),
        gentle_stop_speed: DEFAULT_GENTLE_STOP_SPEED,
        export_fit_on_finish: on(12),
        density,
        cap_speed,
        cap_incline,
        incline_step: DEFAULT_INCLINE_STEP,
        ramp_rate,
        ramp_lead: on(13),
        features,
        features_off,
        hr_sensor: None,
        heart_rate_sensors: on(14),
        heart_rate_zones: on(15),
        hr_zones: HrZones { max, custom },
        pace_zones: Box::new(pace_zones),
        zwo_workouts: false,
        map_pictures: false,
        zwo_race: Race::default(),
        zwo_paces: Box::default(),
        record_logs: on(16),
        quick_speeds,
        quick_inclines,
        workout_profile_collapsed: on(17),
        foot_pod: on(18),
        check_updates: on(19),
        safety_notice: 0,
    }
    .sanitized())
}

fn read_range(r: &mut In<'_>) -> Read<(u16, u16)> {
    let slow = r.u16()?;
    let width = r.u16()?;
    let fast = slow
        .checked_sub(width)
        .ok_or(CodecError::Broken("a pace zone range"))?;
    Ok((slow, fast))
}

fn read_pace_zones(r: &mut In<'_>) -> Read<PaceZones> {
    let flags = r.u8()?;
    if flags >> 2 != 0 {
        return Err(CodecError::Broken("unknown threshold bits"));
    }
    let threshold_pace = if flags & 1 == 1 { Some(r.u16()?) } else { None };
    let threshold_hr = if flags & 2 == 2 { Some(r.u16()?) } else { None };
    let next_id = r.var_bits(128)?;
    let named = r.u8()?;
    let mut zones = Vec::new();
    for (i, key) in ZONES.iter().enumerate() {
        let name = if named >> i & 1 == 1 {
            Some(r.str()?)
        } else {
            None
        };
        let (slow, fast) = read_range(r)?;
        zones.push(WireZone {
            key: ZoneKey::from_key(key),
            id: 0,
            name,
            slow,
            fast,
        });
    }
    for _ in 0..r.count()? {
        let id = r.var_bits(128)?;
        let name = r.str()?;
        let (slow, fast) = read_range(r)?;
        zones.push(WireZone {
            key: None,
            id,
            name: Some(name),
            slow,
            fast,
        });
    }
    Ok(PaceZones::from_wire(
        zones,
        next_id,
        threshold_pace,
        threshold_hr,
    ))
}

fn read_step(r: &mut In<'_>, head: u8) -> Read<Step> {
    if head & 0x80 != 0 {
        return Err(CodecError::Broken("a step with unknown bits"));
    }
    let kind = match head & 7 {
        0 => StepKind::Warmup,
        1 => StepKind::Work,
        2 => StepKind::Recover,
        3 => StepKind::Cooldown,
        4 => StepKind::Other,
        _ => return Err(CodecError::Broken("an unknown step kind")),
    };
    let end = match head >> 3 & 3 {
        0 => StepEnd::Time(Duration::from_secs(r.u64()?)),
        1 => StepEnd::Time(Duration::from_millis(r.u64()?)),
        2 => StepEnd::Distance(Distance::from_metres(r.u32()?)),
        _ => StepEnd::Open,
    };
    let zone_speed = |r: &mut In<'_>| -> Read<Speed> {
        match r.u16()? {
            0 => Err(CodecError::Broken("a pace zone step without a speed")),
            s => Ok(Speed::from_centi_kmh(s)),
        }
    };
    let mut code = r.u8()?;
    let route = if code == ROUTE {
        let route = Route::decode(&r.text(MAX_ROUTE_TEXT)?)
            .map_err(|_| CodecError::Broken("a damaged route"))?;
        code = r.u8()?;
        Some(Arc::new(route))
    } else {
        None
    };
    let target = match code {
        0 => Target::Keep,
        1 => Target::Pace(Pace::from_secs_per_km(r.u16()?)),
        2 => Target::Speed(Speed::from_centi_kmh(r.u16()?)),
        3 => Target::Speed(Speed::from_centi_kmh(
            r.u16()?
                .checked_mul(10)
                .ok_or(CodecError::Broken("a number out of range"))?,
        )),
        4 => Target::Named(PaceId::from_u128(r.id()?)),
        5 => {
            let zone = ZoneRef::Custom(ZoneId::from_u128(r.var_bits(128)?));
            Target::Zone {
                zone,
                speed: zone_speed(r)?,
            }
        }
        6 => Target::NoTarget {
            speed: DEFAULT_WALKING_SPEED,
        },
        n @ 16..=23 => {
            let key = ZONES
                .get(usize::from(n - 16))
                .and_then(|k| ZoneKey::from_key(k))
                .ok_or(CodecError::Broken("an unknown pace zone"))?;
            Target::Zone {
                zone: ZoneRef::Builtin(key),
                speed: zone_speed(r)?,
            }
        }
        _ => return Err(CodecError::Broken("an unknown target")),
    };
    let incline = if head & 0x20 != 0 {
        Some(Incline::from_deci_percent(r.i16()?))
    } else {
        None
    };
    let note = if head & 0x40 != 0 {
        Some(r.str()?)
    } else {
        None
    };
    Ok(Step {
        kind,
        end,
        target,
        incline,
        note,
        route,
    })
}
