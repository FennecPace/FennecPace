//! Workout files: one or several workouts in one file, to send to someone else (a coach's
//! workouts for an athlete) and to import from them.
//!
//! # Format
//!
//! `fennecpace-workouts-YYYYMMDD-HHMMSS.fpworkouts` (local time; `...Z` in UTC when the offset
//! is not known). The extension is the app's own, so a workout file is never mistaken for a
//! data file (`fennecpace-data-*.json`, [`crate::backup`]); each import names the other file
//! when it is given one. The content is one JSON object:
//!
//! ```json
//! {"format": "fennecpace-workouts", "version": 1, "workouts": [
//!   {"name": "Hills", "blocks": [
//!     {"step": {"kind": "warmup", "end": {"time-ms": 600000}, "target": {"speed-centi-kmh": 800}}},
//!     {"repeat": {"count": 6, "skip-last-recovery": true, "steps": [
//!       {"kind": "work", "end": {"time-ms": 60000}, "target": {"pace-s-per-km": 300},
//!        "incline-deci-percent": 60, "note": "steady"},
//!       {"kind": "recover", "end": {"distance-m": 200}, "target": "keep"}]}}]}]}
//! ```
//!
//! A block is written exactly as in the app's own `workouts.json` (see
//! [`crate::persist::workouts`]), in the app's internal units: time in milliseconds, distance in
//! metres, pace in seconds per km, speed in 0.01 km/h, incline in 0.1 %. Nothing else is in the
//! file: no workout id (an import gives each workout a new one), no settings, no limits, no
//! runs, no devices, no heart rate, no names of the user or a device, no paths. A `named`
//! target (a pace stored under a name in the sender's app) cannot be carried: such a workout is
//! refused by the export and by the import.
//!
//! ## Version 2: pace zones
//!
//! A step that asks for a pace zone is carried as the zone and the speed it had at the
//! sender's: `{"zone": {"key": "threshold", "speed-centi-kmh": 1022}}` for a built-in zone,
//! `{"zone": {"id": "<32 hex digits>", "speed-centi-kmh": 1150}}` for one of the sender's
//! own. The reader keeps a built-in zone as a zone, so the step runs at the receiver's own
//! zone of that key (a coach's "5 × 1 km at threshold" runs at each athlete's threshold); a
//! zone of the sender's own means nothing elsewhere and becomes a fixed speed with the
//! sender's value ([`foreign_zones_fixed`]). The import sheet says which it is, per workout.
//!
//! A file with such a step is written as version 2, any other file as version 1 as before, so
//! a file without zones still imports into an app from before the zones. That older app reads
//! version 1 only and refuses a version 2 file with "update the app first" instead of
//! misreading it. This app reads both; a zone in a file that calls itself version 1 is not
//! accepted (that workout is listed as not importable).
//!
//! ## Version 3: groups in groups
//!
//! An outer group holds steps and repeat groups and runs them several times:
//! `{"outer": {"count": 3, "skip-last-recovery": true, "blocks": [{"repeat": ...}, {"step": ...}]}}`.
//! A file with one is written as version 3 and refused by an older app with "update the app
//! first"; an outer group in a file that calls itself version 1 or 2 is not accepted.
//!
//! ## Version 4: steps without a target
//!
//! `"target": "no-target"`: the belt slows to the walking speed, which is the receiver's own
//! setting and not in the file. A file with one is written as version 4 and refused by an older
//! app; such a step in a file that calls itself an earlier version is not accepted.
//!
//! ## Version 5: routes
//!
//! A step with a route carries it as one text, `"route": "h..."`
//! ([`Route::encode`](fennecpace_core::workout::route::Route::encode)). Such a file is written
//! as version 5 and refused by an older app; a route in a file that calls itself an earlier
//! version is not accepted.
//!
//! # Import: a file from another person is hostile input
//!
//! Read strictly, with fixed bounds; nothing in the file is trusted:
//!
//! - the whole file: at most [`MAX_FILE_BYTES`], UTF-8 JSON, `format` exactly [`FORMAT`],
//!   `version` 1 to [`FORMAT_VERSION`] (a higher one: the file is from a newer app), no
//!   other keys, 1 to [`MAX_WORKOUTS`] workouts. A file that fails any of these imports
//!   nothing and says why.
//! - each workout: a name of at most [`MAX_NAME_CHARS`] characters and a note of at most
//!   [`MAX_NOTE_CHARS`], without control characters; 1 to [`MAX_STEPS`] steps; repeat groups
//!   at most two levels deep (an outer group holds no outer group), each with steps and a count of 1 to
//!   [`MAX_REPEAT_COUNT`]; a step ends after 1 ms to [`MAX_STEP_TIME_MS`] or 1 m to
//!   [`MAX_STEP_DISTANCE_M`], or when skipped; a speed of at most [`MAX_SPEED_CENTI_KMH`] (a
//!   pace zone's speed also at least 0.01 km/h, so a zone step is never without a speed); a pace
//!   of [`MIN_PACE_S_PER_KM`] to [`MAX_PACE_S_PER_KM`]; an incline of [`MIN_INCLINE_DECI`] to
//!   [`MAX_INCLINE_DECI`]. Numbers are JSON integers of the stored unit: a fraction, a negative
//!   value where none is allowed, NaN or infinity (not JSON at all) fail to parse.
//!
//! One workout that fails these checks does not refuse the file: it is listed as not
//! importable, with the reason, and the others can be imported. The bounds are generous on
//! purpose: a workout is stored exactly as written, and the belt controller clamps every
//! target to the connected machine's range and the user's caps at run time.
//!
//! The export applies the same checks, so it never writes a file the import refuses.

use std::path::{Path, PathBuf};

use fennecpace_core::session::UnixMillis;
use fennecpace_core::units::{Distance, Incline, Pace, Speed};
use std::num::NonZeroU16;

use fennecpace_core::workout::model::{Block, Step, StepEnd, Target, Workout};
use fennecpace_core::workout::zones::ZoneRef;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::backup::{Found, find_files};
use crate::ext::{PathExt as _, StrExt as _};
use crate::model::local_time::{self, UtcOffset};
use crate::persist::workouts::{
    BlockDto, block, block_dto, uses_no_target, uses_outer, uses_routes, uses_zones, version_for,
};

/// The `format` of a workout file.
pub const FORMAT: &str = "fennecpace-workouts";

/// The newest version this app writes and reads: with routes.
pub const FORMAT_VERSION: u64 = 5;

/// The version with steps without a target and no route.
pub const FORMAT_VERSION_NO_TARGET: u64 = 4;

/// The version with outer groups and no step without a target.
pub const FORMAT_VERSION_OUTER: u64 = 3;

/// The version with pace zone targets and no outer groups.
pub const FORMAT_VERSION_ZONES: u64 = 2;

/// The version without pace zone targets, written for a file in which no step asks for a
/// zone.
pub const FORMAT_VERSION_PLAIN: u64 = 1;

/// The file's extension, without the dot.
pub const EXTENSION: &str = "fpworkouts";

/// MIME type of the file, for platforms that share it.
pub const MIME: &str = "application/json";

/// Largest file read: 4 MB. A file of [`MAX_WORKOUTS`] long workouts is far smaller, also when
/// each of them has a route (about 20 kB).
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Most workouts in one file.
pub const MAX_WORKOUTS: usize = 100;

/// Most steps in one workout, a repeat group's steps counted once: the editor's bound.
pub const MAX_STEPS: usize = crate::model::editor::MAX_EDITOR_STEPS;

/// Highest repeat count.
pub const MAX_REPEAT_COUNT: u16 = 999;

/// Longest workout name: the editor's bound.
pub const MAX_NAME_CHARS: usize = crate::model::fields::MAX_NAME_CHARS;

/// Longest step note: the editor's bound.
pub const MAX_NOTE_CHARS: usize = crate::model::fields::MAX_NOTE_CHARS;

/// Longest step time, ms: the editor's bound (24 h).
pub const MAX_STEP_TIME_MS: u64 = 24 * 3600 * 1000;

/// Longest step distance, metres: the editor's bound (1000 km).
pub const MAX_STEP_DISTANCE_M: u32 = crate::model::fields::MAX_STEP_DISTANCE_M;

/// Highest speed target, 0.01 km/h: 60.0 km/h, above any treadmill.
pub const MAX_SPEED_CENTI_KMH: u16 = 6000;

/// Fastest pace target, s/km: 1:00 /km, the pace of [`MAX_SPEED_CENTI_KMH`].
pub const MIN_PACE_S_PER_KM: u16 = 60;

/// Slowest pace target, s/km: 60:00 /km (1 km/h).
pub const MAX_PACE_S_PER_KM: u16 = 3600;

/// Lowest incline, 0.1 %: −30.0 %.
pub const MIN_INCLINE_DECI: i16 = -300;

/// Highest incline, 0.1 %: 60.0 %.
pub const MAX_INCLINE_DECI: i16 = 600;

/// `fennecpace-workouts-YYYYMMDD-HHMMSS.fpworkouts` for an export at `at`, in local time with
/// `offset` (`...Z` in UTC when it is not known).
#[must_use]
pub fn file_name(at: UnixMillis, offset: Option<UtcOffset>) -> String {
    format!("{FORMAT}-{}.{EXTENSION}", local_time::stamp(at, offset))
}

/// Whether `file_name` has the workout file's extension.
#[must_use]
pub fn is_workout_file_name(file_name: &str) -> bool {
    file_name.has_extension(EXTENSION)
}

#[derive(Serialize)]
struct FileOut<'a> {
    format: &'a str,
    version: u64,
    workouts: Vec<WorkoutOut<'a>>,
}

#[derive(Serialize)]
struct WorkoutOut<'a> {
    name: &'a str,
    blocks: Vec<BlockDto>,
}

/// The file holding `workouts`, in order, under their names. Their ids are not written.
///
/// # Errors
///
/// No workouts, more than [`MAX_WORKOUTS`], or a workout the import would refuse:
/// "“name” cannot be shared: why".
pub fn export(workouts: &[&Workout]) -> Result<Vec<u8>, String> {
    if workouts.is_empty() {
        return Err("no workout chosen".to_owned());
    }
    if workouts.len() > MAX_WORKOUTS {
        return Err(format!("at most {MAX_WORKOUTS} workouts fit in one file"));
    }
    for workout in workouts {
        check_name(&workout.name)
            .and_then(|()| check_blocks(&workout.blocks))
            .map_err(|why| format!("“{}” cannot be shared: {why}", workout.name))?;
    }
    let version = u64::from(version_for(workouts.iter().map(|w| w.blocks.as_slice())));
    let file = FileOut {
        format: FORMAT,
        version,
        workouts: workouts
            .iter()
            .map(|w| WorkoutOut {
                name: &w.name,
                blocks: w.blocks.iter().map(block_dto).collect(),
            })
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
    text.push('\n');
    Ok(text.into_bytes())
}

/// One workout of a file, as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    /// Its name in the file; "Workout n" when even that could not be read.
    pub name: String,
    /// Its blocks, or why it cannot be imported.
    pub blocks: Result<Vec<Block>, String>,
    /// The same at the pace it was once run at, if the file says so (`.gpx` files).
    pub paced: Option<Box<Paced>>,
}

/// A recorded run as workouts at the pace it was run at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paced {
    /// The average pace, without the pauses.
    pub average: Pace,
    /// The whole way at the average pace.
    pub at_average: Vec<Block>,
    /// A step for every piece of the way, at the pace of that piece.
    pub by_piece: Vec<Block>,
    /// The length of a piece, km; the same for every run of a file.
    pub piece_km: u32,
}

/// A workout file that passed the file's checks. Each workout carries its own outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkoutFile {
    /// The workouts, in the file's order.
    pub workouts: Vec<Incoming>,
}

#[derive(Deserialize)]
struct Envelope {
    format: String,
    version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIn {
    #[allow(dead_code, reason = "checked through the envelope")]
    format: String,
    #[allow(dead_code, reason = "checked through the envelope")]
    version: u64,
    workouts: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkoutIn {
    name: String,
    blocks: Vec<BlockDto>,
}

/// Only the name, to label a workout whose blocks cannot be read.
#[derive(Deserialize)]
struct NameOnly {
    name: String,
}

/// "the file is cut short" for a JSON error at the end of the input, else `damaged`.
fn damaged(e: &serde_json::Error, damaged: &str) -> String {
    if e.is_eof() {
        "the file is cut short".to_owned()
    } else {
        format!("{damaged} ({e})")
    }
}

/// Reads and checks a workout file. Nothing is written.
///
/// # Errors
///
/// What is wrong with the file as a whole, in plain words: empty, not JSON, cut short, a data
/// file or another file, from a newer app, no workouts or too many.
pub fn parse(text: &str) -> Result<WorkoutFile, String> {
    if text.trim().is_empty() {
        return Err("the file is empty".to_owned());
    }
    let envelope: Envelope = serde_json::from_str(text)
        .map_err(|e| damaged(&e, "this is not a FennecPace workout file"))?;
    if envelope.format == crate::backup::FORMAT {
        return Err(
            "this is a FennecPace data file with all your data, not a workout file. \
                    Import it under Settings, Data."
                .to_owned(),
        );
    }
    if envelope.format != FORMAT {
        return Err("this is not a FennecPace workout file".to_owned());
    }
    if envelope.version > FORMAT_VERSION {
        return Err(format!(
            "the file comes from a newer FennecPace (workout file version {}); update the app \
             first",
            envelope.version
        ));
    }
    if envelope.version < FORMAT_VERSION_PLAIN {
        return Err(format!("unknown workout file version {}", envelope.version));
    }
    let file: FileIn =
        serde_json::from_str(text).map_err(|e| damaged(&e, "the file is damaged"))?;
    if file.workouts.is_empty() {
        return Err("the file holds no workout".to_owned());
    }
    if file.workouts.len() > MAX_WORKOUTS {
        return Err(format!(
            "the file holds {} workouts; at most {MAX_WORKOUTS} can be imported at once",
            file.workouts.len()
        ));
    }
    let workouts = file
        .workouts
        .iter()
        .enumerate()
        .map(|(i, raw)| incoming(i, raw.get(), envelope.version))
        .collect();
    Ok(WorkoutFile { workouts })
}

/// One workout of the file: read and checked on its own. `version` is the file's.
fn incoming(index: usize, text: &str, version: u64) -> Incoming {
    let fallback = || format!("Workout {}", index + 1);
    match serde_json::from_str::<WorkoutIn>(text) {
        Ok(w) => checked(index, w.name, || {
            let blocks = w
                .blocks
                .into_iter()
                .map(block)
                .collect::<Result<Vec<_>, _>>()?;
            check_blocks(&blocks)?;
            if version < FORMAT_VERSION_ZONES && uses_zones(&blocks) {
                return Err(
                    "a step asks for a pace zone, which a version 1 workout file cannot hold"
                        .to_owned(),
                );
            }
            if version < FORMAT_VERSION && uses_routes(&blocks) {
                return Err(format!(
                    "a step has a route, which a version {version} workout file cannot hold"
                ));
            }
            if version < FORMAT_VERSION_NO_TARGET && uses_no_target(&blocks) {
                return Err(format!(
                    "a step has no target, which a version {version} workout file cannot hold"
                ));
            }
            if version < FORMAT_VERSION_OUTER && uses_outer(&blocks) {
                return Err(format!(
                    "a repeat group holds a repeat group, which a version {version} workout file cannot hold"
                ));
            }
            Ok(blocks)
        }),
        Err(e) => Incoming {
            name: serde_json::from_str::<NameOnly>(text)
                .ok()
                .and_then(|n| shown_name(&n.name))
                .unwrap_or_else(fallback),
            blocks: Err(format!("it cannot be read ({e})")),
            paced: None,
        },
    }
}

/// One workout with its name checked, then its blocks (`blocks` reads and checks them); a
/// name that fails is shown made safe, or as "Workout n".
fn checked(
    index: usize,
    name: String,
    blocks: impl FnOnce() -> Result<Vec<Block>, String>,
) -> Incoming {
    let checked = check_name(&name).and_then(|()| blocks());
    let name = if checked.is_ok() {
        name
    } else {
        shown_name(&name).unwrap_or_else(|| format!("Workout {}", index + 1))
    };
    Incoming {
        name,
        blocks: checked,
        paced: None,
    }
}

/// The workouts of a set of codes that holds workouts alone (device transfer), checked one
/// by one as the workouts of a file are ([`check_blocks`], the name's bounds), so they go
/// to the same import sheet under the same rules. A pace zone needs no file version here:
/// the layout carries zones from its start.
#[must_use]
pub fn received(workouts: Vec<(String, Vec<Block>)>) -> WorkoutFile {
    WorkoutFile {
        workouts: workouts
            .into_iter()
            .enumerate()
            .map(|(i, (name, blocks))| {
                checked(i, name, || {
                    check_blocks(&blocks)?;
                    Ok(blocks)
                })
            })
            .collect(),
    }
}

/// A name that failed a check, made safe to show: control characters dropped, cut to the
/// bound with "…". `None` when nothing is left.
fn shown_name(name: &str) -> Option<String> {
    let clean: String = name.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    if clean.is_empty() {
        return None;
    }
    if clean.chars().count() > MAX_NAME_CHARS {
        let mut cut: String = clean.chars().take(MAX_NAME_CHARS - 1).collect();
        cut.push('…');
        Some(cut)
    } else {
        Some(clean.to_owned())
    }
}

fn check_text(text: &str, what: &str, max: usize) -> Result<(), String> {
    if text.chars().count() > max {
        return Err(format!("its {what} is longer than {max} characters"));
    }
    if text.chars().any(char::is_control) {
        return Err(format!("its {what} holds control characters"));
    }
    Ok(())
}

/// The name's bounds. An empty name passes: the user names the workout before importing it.
fn check_name(name: &str) -> Result<(), String> {
    check_text(name, "name", MAX_NAME_CHARS)
}

/// Every bound of the module documentation on the blocks.
///
/// # Errors
///
/// The first problem, in plain words.
pub fn check_blocks(blocks: &[Block]) -> Result<(), String> {
    if blocks.is_empty() {
        return Err("it has no steps".to_owned());
    }
    let steps = crate::model::editor::step_count(blocks);
    if steps > MAX_STEPS {
        return Err(format!(
            "it has {steps} steps; at most {MAX_STEPS} are allowed"
        ));
    }
    check_level(blocks, false)
}

/// The blocks of the workout (`inside` unset) or of an outer group.
fn check_level(blocks: &[Block], inside: bool) -> Result<(), String> {
    let count = |count: NonZeroU16| {
        if count.get() > MAX_REPEAT_COUNT {
            return Err(format!(
                "a repeat group runs {count} times; at most {MAX_REPEAT_COUNT} are allowed"
            ));
        }
        Ok(())
    };
    for entry in blocks {
        match entry {
            Block::Step(step) => check_step(step)?,
            Block::Repeat(repeat) => {
                if repeat.steps.is_empty() {
                    return Err("a repeat group has no steps".to_owned());
                }
                count(repeat.count)?;
                for step in &repeat.steps {
                    check_step(step)?;
                }
            }
            Block::Outer(_) if inside => {
                return Err("its repeat groups are nested more than two levels".to_owned());
            }
            Block::Outer(outer) => {
                if outer.blocks.is_empty() {
                    return Err("a repeat group has no steps".to_owned());
                }
                count(outer.count)?;
                check_level(&outer.blocks, true)?;
            }
        }
    }
    Ok(())
}

fn check_step(step: &Step) -> Result<(), String> {
    match step.end {
        StepEnd::Time(time) => {
            let ms = time.as_millis();
            if ms == 0 || ms > u128::from(MAX_STEP_TIME_MS) {
                return Err("a step's time is 0 or longer than 24 hours".to_owned());
            }
        }
        StepEnd::Distance(distance) => {
            if distance == Distance::ZERO || distance.metres() > MAX_STEP_DISTANCE_M {
                return Err("a step's distance is 0 or longer than 1000 km".to_owned());
            }
        }
        StepEnd::Open => {}
    }
    match step.target {
        Target::Speed(speed) if speed.centi_kmh() > MAX_SPEED_CENTI_KMH => {
            return Err(format!(
                "a step asks for more than {} km/h",
                MAX_SPEED_CENTI_KMH / 100
            ));
        }
        Target::Pace(pace)
            if !(MIN_PACE_S_PER_KM..=MAX_PACE_S_PER_KM).contains(&pace.secs_per_km()) =>
        {
            return Err(format!(
                "a step asks for a pace of {}; paces from {} to {} are allowed",
                pace_text(pace),
                pace_text(Pace::from_secs_per_km(MIN_PACE_S_PER_KM)),
                pace_text(Pace::from_secs_per_km(MAX_PACE_S_PER_KM)),
            ));
        }
        Target::Named(_) => {
            return Err(
                "a step uses a named pace, which only the app it came from knows".to_owned(),
            );
        }
        Target::Zone { speed, .. }
            if speed.centi_kmh() == 0 || speed.centi_kmh() > MAX_SPEED_CENTI_KMH =>
        {
            return Err(format!(
                "a pace zone step carries no speed, or more than {} km/h",
                MAX_SPEED_CENTI_KMH / 100
            ));
        }
        Target::Speed(_)
        | Target::Pace(_)
        | Target::Keep
        | Target::NoTarget { .. }
        | Target::Zone { .. } => {}
    }
    if let Some(incline) = step.incline.map(Incline::deci_percent)
        && !(MIN_INCLINE_DECI..=MAX_INCLINE_DECI).contains(&incline)
    {
        return Err(format!(
            "a step asks for an incline of {}; {} to {} are allowed",
            crate::model::fields::incline_label(Incline::from_deci_percent(incline)),
            crate::model::fields::incline_label(Incline::from_deci_percent(MIN_INCLINE_DECI)),
            crate::model::fields::incline_label(Incline::from_deci_percent(MAX_INCLINE_DECI)),
        ));
    }
    if let Some(note) = &step.note {
        check_text(note, "note", MAX_NOTE_CHARS)?;
    }
    Ok(())
}

/// How the steps of an imported workout use pace zones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ZoneUse {
    /// Steps that ask for a built-in zone: they run at the receiver's own zone.
    pub builtin: usize,
    /// Steps that asked for a zone of the sender's own: they are fixed speeds now.
    pub foreign: usize,
}

/// Makes every step that asks for a zone of the sender's own a fixed speed with the sender's
/// value (to 0.1 km/h), and counts both kinds of zone step. A zone of the sender's own is
/// never matched against the receiver's zones: its id means nothing on another installation.
pub fn foreign_zones_fixed(blocks: &mut [Block]) -> ZoneUse {
    let mut zones = ZoneUse::default();
    for block in blocks {
        for step in block.steps_mut() {
            match step.target {
                Target::Zone {
                    zone: ZoneRef::Builtin(_),
                    ..
                } => zones.builtin += 1,
                Target::Zone {
                    zone: ZoneRef::Custom(_),
                    speed,
                } => {
                    zones.foreign += 1;
                    let tenth = Speed::from_centi_kmh(10);
                    // Never a step without a speed: the slowest value is 0.1 km/h.
                    step.target = Target::Speed(speed.snap(tenth).max(tenth));
                }
                Target::Pace(_)
                | Target::Named(_)
                | Target::Speed(_)
                | Target::Keep
                | Target::NoTarget { .. } => {}
            }
        }
    }
    zones
}

/// "5:00 /km".
fn pace_text(pace: Pace) -> String {
    let s = pace.secs_per_km();
    format!("{}:{:02} /km", s / 60, s % 60)
}

/// Reads and checks the workout file at `path`, at most [`MAX_FILE_BYTES`].
///
/// # Errors
///
/// It cannot be read, is too big, is not UTF-8 or fails [`parse`].
pub fn read(path: &Path) -> Result<WorkoutFile, String> {
    let text = read_text(path, "this is not a FennecPace workout file (not text)")?;
    parse(&text)
}

/// Whether `file_name` is that of a file workouts are imported from: this one, a `.zwo` or a
/// `.gpx` file.
#[must_use]
pub fn is_importable(file_name: &str) -> bool {
    is_workout_file_name(file_name)
        || crate::zwo::is_zwo_file_name(file_name)
        || crate::gpx::is_gpx_file_name(file_name)
}

/// Every file workouts are imported from ([`is_importable`]) in `folders` (not their
/// subfolders), in no particular order. A folder that cannot be read is skipped. Nothing is
/// opened.
#[must_use]
pub fn list_files(folders: &[PathBuf]) -> Vec<Found> {
    find_files(folders, is_importable)
}

/// The text of the workout file at `path`, of any kind: at most [`MAX_FILE_BYTES`]. `not_text`
/// is the reason given for content that is not UTF-8.
pub(crate) fn read_text(path: &Path, not_text: &str) -> Result<String, String> {
    path.read_text(MAX_FILE_BYTES, "a workout file", not_text)
}

#[cfg(test)]
mod tests;
