//! The user's saved workouts on disk: `workouts.json` next to the settings file.
//!
//! Format, version 1 (version 2 is the same with the `zone` target, version 3 with the `outer`
//! block as well, version 4 with the `no-target` target too, version 5 with routes):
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
//! `open`. Targets: `pace-s-per-km`, `speed-centi-kmh`, `keep`, `named` (32 hex digits) and, from
//! version 2, `zone`: a pace zone with the speed the step last had,
//! `{"zone": {"key": "threshold", "speed-centi-kmh": 1022}}` for a built-in zone and
//! `{"zone": {"id": "<32 hex digits>", "speed-centi-kmh": 1150}}` for one of the user's own.
//! From version 4 there is `no-target`; its walking speed is a setting and not in the file.
//! Incline and note may be left out. From version 5 a step may have a `route`: the text of
//! [`Route::encode`].
//!
//! From version 3 a block may be an outer group, which holds steps and repeat groups (and
//! nothing deeper):
//! `{"outer": {"count": 3, "skip-last-recovery": true, "blocks": [{"repeat": ...}, {"step": ...}]}}`.
//!
//! The file is written as version 1 while no step asks for a zone and no group holds a group,
//! so that it stays readable by a FennecPace from before these, as version 2 once a step asks
//! for a zone, as version 3 once there is an outer group, as version 4 once a step has no
//! target, and as version 5 once a step has a route: an older app then leaves it alone as a
//! newer file instead of misreading it. All five versions are read.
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
use std::sync::Arc;
use std::time::Duration;

use fennecpace_core::units::{Distance, Incline, Pace, Speed};
use fennecpace_core::workout::model::{
    Block, DEFAULT_WALKING_SPEED, OuterRepeat, PaceId, Repeat, Step, StepEnd, StepKind, Target,
    Workout, WorkoutId,
};
use fennecpace_core::workout::route::Route;
use fennecpace_core::workout::zones::{ZoneId, ZoneKey, ZoneRef};
use serde::{Deserialize, Serialize};

use super::{check_version, hex, load_with, write_atomic};

/// File name inside the settings directory.
pub const FILE_NAME: &str = "workouts.json";

/// The newest format this version writes and reads: with routes.
pub const FORMAT_VERSION: u32 = 5;

/// The format with steps without a target and no route.
pub const FORMAT_VERSION_NO_TARGET: u32 = 4;

/// The format with outer groups and no step without a target.
pub const FORMAT_VERSION_OUTER: u32 = 3;

/// The format with pace zone targets and no outer groups.
pub const FORMAT_VERSION_ZONES: u32 = 2;

/// The format without pace zone targets, written while no step asks for a zone.
pub const FORMAT_VERSION_PLAIN: u32 = 1;

/// What loading found; without a file there are no saved workouts.
pub type Loaded = super::Loaded<Vec<Workout>>;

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
    Outer(OuterDto),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) struct OuterDto {
    count: u16,
    skip_last_recovery: bool,
    blocks: Vec<BlockDto>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route: Option<String>,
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
    NoTarget,
    Zone(ZoneDto),
}

/// A pace zone target: the zone (exactly one of `key` and `id`) and the speed the step last
/// had.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) struct ZoneDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    speed_centi_kmh: u16,
}

fn zone_target(dto: ZoneDto) -> Result<Target, String> {
    let zone = match (dto.key, dto.id) {
        (Some(key), None) => ZoneRef::Builtin(
            ZoneKey::from_key(&key).ok_or_else(|| format!("an unknown pace zone {key:?}"))?,
        ),
        (None, Some(id)) => ZoneRef::Custom(ZoneId::from_u128(parse_hex(&id)?)),
        _ => return Err("a pace zone needs a key or an id, not both".to_owned()),
    };
    if dto.speed_centi_kmh == 0 {
        return Err("a pace zone step without a speed".to_owned());
    }
    Ok(Target::Zone {
        zone,
        speed: Speed::from_centi_kmh(dto.speed_centi_kmh),
    })
}

/// Whether a step of `blocks` asks for a pace zone.
pub(crate) fn uses_zones(blocks: &[Block]) -> bool {
    any_target(blocks, |target| matches!(target, Target::Zone { .. }))
}

/// Whether a step of `blocks` has no target.
pub(crate) fn uses_no_target(blocks: &[Block]) -> bool {
    any_target(blocks, |target| matches!(target, Target::NoTarget { .. }))
}

fn any_target(blocks: &[Block], is: impl Fn(Target) -> bool) -> bool {
    blocks
        .iter()
        .any(|block| block.steps().iter().any(|step| is(step.target)))
}

/// Whether a step of `blocks` has a route.
pub(crate) fn uses_routes(blocks: &[Block]) -> bool {
    blocks
        .iter()
        .any(|block| block.steps().iter().any(|step| step.route.is_some()))
}

/// Whether one of `blocks` is an outer group.
pub(crate) fn uses_outer(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| matches!(block, Block::Outer(_)))
}

/// The lowest format version that can hold `blocks`.
pub(crate) fn version_for<'a>(mut workouts: impl Iterator<Item = &'a [Block]> + Clone) -> u32 {
    if workouts.clone().any(uses_routes) {
        FORMAT_VERSION
    } else if workouts.clone().any(uses_no_target) {
        FORMAT_VERSION_NO_TARGET
    } else if workouts.clone().any(uses_outer) {
        FORMAT_VERSION_OUTER
    } else if workouts.any(uses_zones) {
        FORMAT_VERSION_ZONES
    } else {
        FORMAT_VERSION_PLAIN
    }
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
            Target::NoTarget { .. } => TargetDto::NoTarget,
            Target::Named(id) => TargetDto::Named(hex(id.as_u128())),
            Target::Zone { zone, speed } => {
                let (key, id) = match zone {
                    ZoneRef::Builtin(key) => (Some(key.key().to_owned()), None),
                    ZoneRef::Custom(id) => (None, Some(hex(id.as_u128()))),
                };
                TargetDto::Zone(ZoneDto {
                    key,
                    id,
                    speed_centi_kmh: speed.centi_kmh(),
                })
            }
        },
        incline_deci_percent: step.incline.map(Incline::deci_percent),
        note: step.note.clone(),
        route: step.route.as_ref().map(|route| route.encode()),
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
            TargetDto::NoTarget => Target::NoTarget {
                speed: DEFAULT_WALKING_SPEED,
            },
            TargetDto::Named(id) => Target::Named(PaceId::from_u128(parse_hex(&id)?)),
            TargetDto::Zone(zone) => zone_target(zone)?,
        },
        incline: dto.incline_deci_percent.map(Incline::from_deci_percent),
        note: dto.note,
        route: dto
            .route
            .map(|text| Route::decode(&text).map(Arc::new))
            .transpose()
            .map_err(|e| e.to_string())?,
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
        Block::Outer(o) => BlockDto::Outer(OuterDto {
            count: o.count.get(),
            skip_last_recovery: o.skip_last_recovery,
            blocks: o.blocks.iter().map(block_dto).collect(),
        }),
    }
}

/// A block read from the file.
///
/// # Errors
///
/// A repeat count of 0, an outer group inside an outer group, a named pace id that is not 32
/// hex digits, or a pace zone that is not one: an unknown key, a bad id, both or neither, or
/// no speed.
pub(crate) fn block(dto: BlockDto) -> Result<Block, String> {
    block_at(dto, false)
}

fn block_at(dto: BlockDto, inside: bool) -> Result<Block, String> {
    match dto {
        BlockDto::Outer(_) if inside => Err("repeat groups nested more than two levels".to_owned()),
        BlockDto::Outer(o) => Ok(Block::Outer(OuterRepeat {
            count: NonZeroU16::new(o.count).ok_or_else(|| "a repeat count of 0".to_owned())?,
            skip_last_recovery: o.skip_last_recovery,
            blocks: o
                .blocks
                .into_iter()
                .map(|b| block_at(b, true))
                .collect::<Result<_, _>>()?,
        })),
        BlockDto::Step(s) => step(s).map(Block::Step),
        BlockDto::Repeat(r) => Ok(Block::Repeat(Repeat {
            count: NonZeroU16::new(r.count).ok_or_else(|| "a repeat count of 0".to_owned())?,
            skip_last_recovery: r.skip_last_recovery,
            steps: r.steps.into_iter().map(step).collect::<Result<_, _>>()?,
        })),
    }
}

/// Whether two versions of a workout are the same to the user: name and blocks as the file
/// holds them. The speed a pace zone step last had does not count, it follows the zone.
#[must_use]
pub fn same(a: &Workout, b: &Workout) -> bool {
    let content = |workout: &Workout| {
        let mut workout = workout.clone();
        for step in workout.steps_mut() {
            if let Target::Zone { speed, .. } = &mut step.target {
                *speed = Speed::ZERO;
            }
        }
        let blocks: Vec<BlockDto> = workout.blocks.iter().map(block_dto).collect();
        serde_json::to_string(&blocks).ok()
    };
    a.name == b.name && (a.blocks == b.blocks || content(a) == content(b))
}

fn to_dto(workouts: &[Workout]) -> FileDto {
    let version = version_for(workouts.iter().map(|w| w.blocks.as_slice()));
    FileDto {
        version,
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
    if let Err(newer) = check_version(text, FORMAT_VERSION_PLAIN, FORMAT_VERSION)? {
        return Ok(Err(newer));
    }
    let file: FileDto = serde_json::from_str(text).map_err(|e| e.to_string())?;
    from_dto(file).map(Ok)
}

/// Reads and parses the file at `path`; moves a corrupt one aside.
#[must_use]
pub fn load(path: &Path) -> Loaded {
    load_with(path, from_text)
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

    /// Warm-up, 3 × (4 × (work + recover) + recover).
    fn with_outer() -> Vec<Workout> {
        let timed =
            |kind, secs| Step::new(kind, StepEnd::Time(Duration::from_secs(secs)), Target::Keep);
        vec![Workout {
            id: WorkoutId::from_u128(0x100),
            name: "Sets".to_owned(),
            blocks: vec![
                Block::Step(timed(StepKind::Warmup, 600)),
                Block::Outer(OuterRepeat {
                    count: NonZeroU16::new(3).expect("3"),
                    skip_last_recovery: false,
                    blocks: vec![
                        Block::Repeat(Repeat {
                            count: NonZeroU16::new(4).expect("4"),
                            skip_last_recovery: true,
                            steps: vec![timed(StepKind::Work, 40), timed(StepKind::Recover, 180)],
                        }),
                        Block::Step(timed(StepKind::Recover, 300)),
                    ],
                }),
            ],
        }]
    }

    #[test]
    fn an_outer_group_round_trips_in_a_version_3_file() {
        let path = temp_dir().join(FILE_NAME);
        let workouts = with_outer();
        save(&path, &workouts).expect("saved");
        let text = fs::read_to_string(&path).expect("text");
        assert!(text.contains("\"version\": 3"), "{text}");
        assert!(text.contains("\"outer\""), "{text}");
        let Loaded::Read(loaded) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(loaded, workouts);
        // Without one the file stays what an older app reads.
        assert!(
            to_text(&every_variant())
                .expect("text")
                .contains("\"version\": 1")
        );
    }

    #[test]
    fn an_outer_group_in_an_outer_group_is_moved_aside() {
        assert_corrupt(
            br#"{"version":3,"workouts":[{"id":"00000000000000000000000000000100","name":"x","blocks":[{"outer":{"count":2,"skip-last-recovery":true,"blocks":[{"outer":{"count":2,"skip-last-recovery":true,"blocks":[]}}]}}]}]}"#,
        );
        assert_corrupt(
            br#"{"version":3,"workouts":[{"id":"00000000000000000000000000000100","name":"x","blocks":[{"outer":{"count":0,"skip-last-recovery":true,"blocks":[]}}]}]}"#,
        );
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
        let text = r#"{"version":6,"workouts":[{"anything":"new"}]}"#;
        fs::write(&path, text).expect("written");
        assert!(matches!(load(&path), Loaded::Newer { version: 6 }));
        assert_eq!(fs::read_to_string(&path).expect("kept"), text);
    }

    /// A file as the app wrote it before the pace zones, byte for byte.
    const VERSION_1_SAMPLE: &str = r#"{
  "version": 1,
  "workouts": [
    {
      "id": "00000000000000000000000000000100",
      "name": "Intervals",
      "blocks": [
        {
          "step": {
            "kind": "warmup",
            "end": {
              "time-ms": 600000
            },
            "target": {
              "pace-s-per-km": 450
            },
            "incline-deci-percent": 10
          }
        },
        {
          "repeat": {
            "count": 4,
            "skip-last-recovery": true,
            "steps": [
              {
                "kind": "work",
                "end": {
                  "distance-m": 400
                },
                "target": {
                  "speed-centi-kmh": 1100
                },
                "note": "relaxed"
              },
              {
                "kind": "recover",
                "end": "open",
                "target": "keep"
              }
            ]
          }
        }
      ]
    }
  ]
}"#;

    fn zone_workout() -> Workout {
        let step = |zone| {
            Block::Step(Step::new(
                StepKind::Work,
                StepEnd::Time(Duration::from_secs(60)),
                Target::Zone {
                    zone,
                    speed: Speed::from_centi_kmh(1022),
                },
            ))
        };
        Workout {
            id: WorkoutId::from_u128(0x101),
            name: "Zones".to_owned(),
            blocks: vec![
                step(ZoneRef::Builtin(ZoneKey::Threshold)),
                step(ZoneRef::Custom(ZoneId::from_u128(7))),
            ],
        }
    }

    #[test]
    fn a_file_from_before_the_zones_loads_and_is_written_back_unchanged() {
        let Ok(Ok(workouts)) = from_text(VERSION_1_SAMPLE) else {
            panic!("readable");
        };
        assert_eq!(workouts.len(), 1);
        assert_eq!(workouts[0].name, "Intervals");
        assert_eq!(workouts[0].blocks.len(), 2);
        // Without a zone step the file stays version 1, readable by the older app.
        assert_eq!(to_text(&workouts).expect("text"), VERSION_1_SAMPLE);
    }

    #[test]
    fn zone_steps_round_trip_and_make_the_file_version_2() {
        let workouts = vec![zone_workout()];
        let text = to_text(&workouts).expect("text");
        assert!(text.starts_with("{\n  \"version\": 2,"), "{text}");
        assert!(
            text.contains(r#""key": "threshold""#) && text.contains(r#""speed-centi-kmh": 1022"#)
        );
        assert!(text.contains(r#""id": "00000000000000000000000000000007""#));
        assert_eq!(from_text(&text), Ok(Ok(workouts)));
        // An app from before the zones reads only up to version 1: to it this file is "newer"
        // and left alone, never misread.
        assert!(u64::from(FORMAT_VERSION) > u64::from(FORMAT_VERSION_PLAIN));
    }

    #[test]
    fn a_step_without_a_target_makes_the_file_version_4() {
        let with = |centi| {
            let mut workout = zone_workout();
            workout.blocks.push(Block::Step(Step::new(
                StepKind::Recover,
                StepEnd::Open,
                Target::NoTarget {
                    speed: Speed::from_centi_kmh(centi),
                },
            )));
            workout
        };
        let text = to_text(&[with(450)]).expect("text");
        assert!(text.starts_with("{\n  \"version\": 4,"), "{text}");
        // The walking speed is a setting, not part of the workout.
        assert_eq!(from_text(&text), Ok(Ok(vec![with(300)])));
        assert!(same(&with(450), &with(300)));
    }

    #[test]
    fn a_zone_that_is_not_one_is_moved_aside() {
        let file = |zone: &str| {
            format!(
                r#"{{"version":2,"workouts":[{{"id":"00000000000000000000000000000100","name":"x","blocks":[{{"step":{{"kind":"work","end":"open","target":{{"zone":{zone}}}}}}}]}}]}}"#
            )
        };
        // The good form first, so the bad ones fail for their own reason.
        assert!(matches!(
            from_text(&file(r#"{"key":"easy","speed-centi-kmh":708}"#)),
            Ok(Ok(_))
        ));
        for zone in [
            r#"{"key":"marathon","speed-centi-kmh":708}"#,
            r#"{"key":"easy","speed-centi-kmh":0}"#,
            r#"{"key":"easy","id":"00000000000000000000000000000007","speed-centi-kmh":708}"#,
            r#"{"speed-centi-kmh":708}"#,
            r#"{"id":"7","speed-centi-kmh":708}"#,
            r#"{"key":"easy"}"#,
            r#"{"key":"easy","speed-centi-kmh":70000}"#,
            r#"{"key":"easy","speed-centi-kmh":708,"extra":1}"#,
        ] {
            assert_corrupt(file(zone).as_bytes());
        }
    }
}
