//! The user's saved workouts on disk: `workouts.json` next to the settings file.
//!
//! Format, version 1:
//!
//! ```json
//! {"version": 1, "workouts": [
//!   {"id": "<32 hex digits>", "name": "Intervals", "blocks": [
//!     {"step": {"kind": "warmup", "end": {"time-ms": 600000},
//!               "target": {"pace-s-per-km": 330}, "incline-deci-percent": 10}},
//!     {"repeat": {"count": 4, "skip-last-recovery": true, "steps": [
//!       {"kind": "work", "end": {"distance-m": 400}, "target": {"speed-centi-kmh": 1500},
//!        "note": "relaxed"},
//!       {"kind": "recover", "end": "open", "target": "keep"}]}}]}]}
//! ```
//!
//! Step kinds: `warmup`, `work`, `recover`, `cooldown`, `other`. Ends: `time-ms`, `distance-m`,
//! `open`. Targets: `pace-s-per-km`, `speed-centi-kmh`, `keep`, `named` (32 hex digits). Incline
//! and note may be left out.
//!
//! A file that is not this format, or holds an invalid value (a count of 0, an id that is not
//! 32 hex digits, two workouts with one id) counts as corrupt as a whole: it is moved aside
//! like a corrupt settings file and the list starts empty. A `version` above
//! [`FORMAT_VERSION`] comes from a newer FennecPace: nothing is loaded and the file is never
//! overwritten this session.

use std::collections::HashSet;
use std::io;
use std::num::NonZeroU16;
use std::path::Path;
use std::time::Duration;

use fennecpace_core::units::{Distance, Incline, Pace, Speed};
use fennecpace_core::workout::model::{
    Block, PaceId, Repeat, Step, StepEnd, StepKind, Target, Workout, WorkoutId,
};
use serde::{Deserialize, Serialize};

use super::{Unread, read_text, write_atomic};

/// File name inside the settings directory.
pub const FILE_NAME: &str = "workouts.json";

/// The format this version writes and reads.
pub const FORMAT_VERSION: u32 = 1;

/// What loading found.
#[derive(Debug)]
pub enum Loaded {
    /// The file was read.
    Read(Vec<Workout>),
    /// There is no file yet: no saved workouts.
    Missing,
    /// The file could not be parsed or holds invalid values: no saved workouts. It was moved
    /// to `backup`, or, if `backup` is `None`, it could not be moved and must not be
    /// overwritten.
    Corrupt {
        /// Why.
        error: String,
        /// Where the original now is.
        backup: Option<std::path::PathBuf>,
    },
    /// The file is from a newer version: not loaded, and must not be overwritten.
    Newer {
        /// The version found.
        version: u64,
    },
    /// The file exists but could not be read: must not be overwritten.
    Unreadable(io::Error),
}

#[derive(Deserialize)]
struct Envelope {
    version: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDto {
    version: u32,
    workouts: Vec<WorkoutDto>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkoutDto {
    id: String,
    name: String,
    blocks: Vec<BlockDto>,
}

/// One block as the file writes it. Also the block of a workout file
/// ([`crate::workout_file`]).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum BlockDto {
    Step(StepDto),
    Repeat(RepeatDto),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) struct RepeatDto {
    count: u16,
    skip_last_recovery: bool,
    steps: Vec<StepDto>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) struct StepDto {
    kind: KindDto,
    end: EndDto,
    target: TargetDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    incline_deci_percent: Option<i16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum KindDto {
    Warmup,
    Work,
    Recover,
    Cooldown,
    Other,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum EndDto {
    TimeMs(u64),
    DistanceM(u32),
    Open,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum TargetDto {
    PaceSPerKm(u16),
    SpeedCentiKmh(u16),
    Keep,
    Named(String),
}

fn hex(id: u128) -> String {
    format!("{id:032x}")
}

fn parse_hex(text: &str) -> Result<u128, String> {
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("id {text:?} is not 32 hex digits"));
    }
    u128::from_str_radix(text, 16).map_err(|e| e.to_string())
}

fn step_dto(step: &Step) -> StepDto {
    StepDto {
        kind: match step.kind {
            StepKind::Warmup => KindDto::Warmup,
            StepKind::Work => KindDto::Work,
            StepKind::Recover => KindDto::Recover,
            StepKind::Cooldown => KindDto::Cooldown,
            StepKind::Other => KindDto::Other,
        },
        end: match step.end {
            StepEnd::Time(t) => EndDto::TimeMs(u64::try_from(t.as_millis()).unwrap_or(u64::MAX)),
            StepEnd::Distance(d) => EndDto::DistanceM(d.metres()),
            StepEnd::Open => EndDto::Open,
        },
        target: match step.target {
            Target::Pace(p) => TargetDto::PaceSPerKm(p.secs_per_km()),
            Target::Speed(s) => TargetDto::SpeedCentiKmh(s.centi_kmh()),
            Target::Keep => TargetDto::Keep,
            Target::Named(id) => TargetDto::Named(hex(id.as_u128())),
        },
        incline_deci_percent: step.incline.map(Incline::deci_percent),
        note: step.note.clone(),
    }
}

fn step(dto: StepDto) -> Result<Step, String> {
    Ok(Step {
        kind: match dto.kind {
            KindDto::Warmup => StepKind::Warmup,
            KindDto::Work => StepKind::Work,
            KindDto::Recover => StepKind::Recover,
            KindDto::Cooldown => StepKind::Cooldown,
            KindDto::Other => StepKind::Other,
        },
        end: match dto.end {
            EndDto::TimeMs(ms) => StepEnd::Time(Duration::from_millis(ms)),
            EndDto::DistanceM(m) => StepEnd::Distance(Distance::from_metres(m)),
            EndDto::Open => StepEnd::Open,
        },
        target: match dto.target {
            TargetDto::PaceSPerKm(s) => Target::Pace(Pace::from_secs_per_km(s)),
            TargetDto::SpeedCentiKmh(s) => Target::Speed(Speed::from_centi_kmh(s)),
            TargetDto::Keep => Target::Keep,
            TargetDto::Named(id) => Target::Named(PaceId::from_u128(parse_hex(&id)?)),
        },
        incline: dto.incline_deci_percent.map(Incline::from_deci_percent),
        note: dto.note,
    })
}

/// A block as the file writes it.
pub(crate) fn block_dto(block: &Block) -> BlockDto {
    match block {
        Block::Step(s) => BlockDto::Step(step_dto(s)),
        Block::Repeat(r) => BlockDto::Repeat(RepeatDto {
            count: r.count.get(),
            skip_last_recovery: r.skip_last_recovery,
            steps: r.steps.iter().map(step_dto).collect(),
        }),
    }
}

/// A block read from the file.
///
/// # Errors
///
/// A repeat count of 0 or a named pace id that is not 32 hex digits.
pub(crate) fn block(dto: BlockDto) -> Result<Block, String> {
    match dto {
        BlockDto::Step(s) => step(s).map(Block::Step),
        BlockDto::Repeat(r) => Ok(Block::Repeat(Repeat {
            count: NonZeroU16::new(r.count).ok_or_else(|| "a repeat count of 0".to_owned())?,
            skip_last_recovery: r.skip_last_recovery,
            steps: r.steps.into_iter().map(step).collect::<Result<_, _>>()?,
        })),
    }
}

fn to_dto(workouts: &[Workout]) -> FileDto {
    FileDto {
        version: FORMAT_VERSION,
        workouts: workouts
            .iter()
            .map(|w| WorkoutDto {
                id: hex(w.id.as_u128()),
                name: w.name.clone(),
                blocks: w.blocks.iter().map(block_dto).collect(),
            })
            .collect(),
    }
}

fn from_dto(file: FileDto) -> Result<Vec<Workout>, String> {
    let mut ids = HashSet::new();
    file.workouts
        .into_iter()
        .map(|w| {
            let id = parse_hex(&w.id)?;
            if !ids.insert(id) {
                return Err(format!("two workouts have the id {}", w.id));
            }
            let blocks = w.blocks.into_iter().map(block).collect::<Result<_, _>>()?;
            Ok(Workout {
                id: WorkoutId::from_u128(id),
                name: w.name,
                blocks,
            })
        })
        .collect()
}

/// The workouts as the file's text.
///
/// # Errors
///
/// Serialisation failed (it does not for these types).
pub fn to_text(workouts: &[Workout]) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(&to_dto(workouts))
}

/// Parses the file's text. `Ok(Err(version))`: a newer format.
pub(crate) fn from_text(text: &str) -> Result<Result<Vec<Workout>, u64>, String> {
    let envelope: Envelope = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if envelope.version > u64::from(FORMAT_VERSION) {
        return Ok(Err(envelope.version));
    }
    if envelope.version < u64::from(FORMAT_VERSION) {
        return Err(format!("unknown version {}", envelope.version));
    }
    let file: FileDto = serde_json::from_str(text).map_err(|e| e.to_string())?;
    from_dto(file).map(Ok)
}

/// Reads and parses the file at `path`; moves a corrupt one aside.
#[must_use]
pub fn load(path: &Path) -> Loaded {
    let text = match read_text(path) {
        Ok(text) => text,
        Err(unread) => return unread.into(),
    };
    match from_text(&text) {
        Ok(Ok(workouts)) => Loaded::Read(workouts),
        Ok(Err(version)) => Loaded::Newer { version },
        Err(error) => Unread::corrupt(path, error).into(),
    }
}

impl From<Unread> for Loaded {
    fn from(unread: Unread) -> Self {
        match unread {
            Unread::Missing => Self::Missing,
            Unread::Corrupt { error, backup } => Self::Corrupt { error, backup },
            Unread::Unreadable(e) => Self::Unreadable(e),
        }
    }
}

/// Writes the workouts: temporary file, then rename.
///
/// # Errors
///
/// Any I/O error; the old file is then left as it was.
pub fn save(path: &Path, workouts: &[Workout]) -> io::Result<()> {
    write_atomic(path, &to_text(workouts).map_err(io::Error::other)?)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::fs;

    use super::*;
    use crate::persist::tests::temp_dir;

    fn every_variant() -> Vec<Workout> {
        let step = |kind, end, target| Step::new(kind, end, target);
        let mut noted = step(
            StepKind::Work,
            StepEnd::Distance(Distance::from_metres(400)),
            Target::Speed(Speed::from_centi_kmh(1550)),
        );
        noted.note = Some("relaxed «arms»".to_owned());
        noted.incline = Some(Incline::from_deci_percent(-15));
        vec![
            Workout {
                id: WorkoutId::from_u128(0x100),
                name: "Everything".to_owned(),
                blocks: vec![
                    Block::Step(
                        step(
                            StepKind::Warmup,
                            StepEnd::Time(Duration::from_millis(600_500)),
                            Target::Pace(Pace::from_secs_per_km(330)),
                        )
                        .with_incline(Incline::from_deci_percent(10)),
                    ),
                    Block::Repeat(Repeat {
                        count: NonZeroU16::MAX,
                        skip_last_recovery: false,
                        steps: vec![
                            noted,
                            step(StepKind::Recover, StepEnd::Open, Target::Keep),
                            step(
                                StepKind::Other,
                                StepEnd::Open,
                                Target::Named(PaceId::from_u128(u128::MAX)),
                            ),
                        ],
                    }),
                    Block::Repeat(Repeat {
                        count: NonZeroU16::MIN,
                        skip_last_recovery: true,
                        steps: vec![],
                    }),
                    Block::Step(step(StepKind::Cooldown, StepEnd::Open, Target::Keep)),
                ],
            },
            Workout {
                id: WorkoutId::from_u128(u128::MAX),
                name: String::new(),
                blocks: vec![],
            },
        ]
    }

    #[test]
    fn every_step_variant_round_trips() {
        let path = temp_dir().join(FILE_NAME);
        let workouts = every_variant();
        save(&path, &workouts).expect("saved");
        let Loaded::Read(loaded) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(loaded, workouts);
    }

    #[test]
    fn the_file_is_versioned_with_kebab_keys() {
        let text = to_text(&every_variant()).expect("text");
        assert!(text.contains("\"version\": 1"));
        for key in [
            "\"time-ms\"",
            "\"distance-m\"",
            "\"open\"",
            "\"pace-s-per-km\"",
            "\"speed-centi-kmh\"",
            "\"keep\"",
            "\"named\"",
            "\"incline-deci-percent\"",
            "\"skip-last-recovery\"",
            "\"00000000000000000000000000000100\"",
        ] {
            assert!(text.contains(key), "{key} missing in {text}");
        }
    }

    #[test]
    fn missing_file_is_empty() {
        assert!(matches!(load(&temp_dir().join(FILE_NAME)), Loaded::Missing));
    }

    #[test]
    fn empty_list_round_trips() {
        let path = temp_dir().join(FILE_NAME);
        save(&path, &[]).expect("saved");
        assert!(matches!(load(&path), Loaded::Read(w) if w.is_empty()));
    }

    fn assert_corrupt(text: &[u8]) {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, text).expect("written");
        let loaded = load(&path);
        let Loaded::Corrupt {
            backup: Some(backup),
            ..
        } = loaded
        else {
            panic!("corrupt with backup expected for {text:?}, got {loaded:?}");
        };
        assert_eq!(fs::read(&backup).expect("backup"), text);
        assert!(backup.ends_with("workouts.json.corrupt"));
        assert!(!path.exists());
    }

    #[test]
    fn bad_json_is_moved_aside() {
        assert_corrupt(b"{ not json");
    }

    #[test]
    fn empty_file_is_moved_aside() {
        assert_corrupt(b"");
    }

    #[test]
    fn non_utf8_is_moved_aside() {
        assert_corrupt(&[0xFF, 0xFE, 0x00]);
    }

    #[test]
    fn a_count_of_zero_is_moved_aside() {
        assert_corrupt(
            br#"{"version":1,"workouts":[{"id":"00000000000000000000000000000100","name":"x","blocks":[{"repeat":{"count":0,"skip-last-recovery":true,"steps":[]}}]}]}"#,
        );
    }

    #[test]
    fn a_short_id_is_moved_aside() {
        assert_corrupt(br#"{"version":1,"workouts":[{"id":"100","name":"x","blocks":[]}]}"#);
    }

    #[test]
    fn duplicate_ids_are_moved_aside() {
        assert_corrupt(
            br#"{"version":1,"workouts":[{"id":"00000000000000000000000000000100","name":"a","blocks":[]},{"id":"00000000000000000000000000000100","name":"b","blocks":[]}]}"#,
        );
    }

    #[test]
    fn version_zero_and_a_missing_version_are_moved_aside() {
        assert_corrupt(br#"{"version":0,"workouts":[]}"#);
        assert_corrupt(br#"{"workouts":[]}"#);
    }

    #[test]
    fn a_newer_version_is_left_alone() {
        let path = temp_dir().join(FILE_NAME);
        let text = r#"{"version":2,"workouts":[{"anything":"new"}]}"#;
        fs::write(&path, text).expect("written");
        assert!(matches!(load(&path), Loaded::Newer { version: 2 }));
        assert_eq!(fs::read_to_string(&path).expect("kept"), text);
    }
}
