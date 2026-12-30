#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::num::NonZeroU16;
use std::time::Duration;

use fennecpace_core::units::{Distance, Incline, Pace, Speed};
use fennecpace_core::workout::model::{
    Block, OuterRepeat, PaceId, Repeat, Step, StepEnd, StepKind, Target, Workout, WorkoutId,
};

use fennecpace_core::workout::zones::{ZoneId, ZoneKey, ZoneRef};

use super::*;

/// A fresh folder of its own for one test.
fn scratch(tag: u32) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "fennecpace-workout-file-{tag}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch folder");
    dir
}

fn step(target: Target) -> Step {
    Step::new(
        StepKind::Work,
        StepEnd::Time(Duration::from_secs(60)),
        target,
    )
}

fn speed(centi: u16) -> Target {
    Target::Speed(Speed::from_centi_kmh(centi))
}

fn workout(name: &str, blocks: Vec<Block>) -> Workout {
    Workout {
        id: WorkoutId::from_u128(0x1234),
        name: name.to_owned(),
        blocks,
    }
}

fn hills() -> Workout {
    let mut noted = step(Target::Pace(Pace::from_secs_per_km(300)))
        .with_incline(Incline::from_deci_percent(60));
    noted.note = Some("steady «arms»".to_owned());
    workout(
        "Hills",
        vec![
            Block::Step(Step::new(
                StepKind::Warmup,
                StepEnd::Time(Duration::from_secs(600)),
                speed(800),
            )),
            Block::Repeat(Repeat {
                count: NonZeroU16::new(6).expect("6"),
                skip_last_recovery: true,
                steps: vec![
                    noted,
                    Step::new(
                        StepKind::Recover,
                        StepEnd::Distance(Distance::from_metres(200)),
                        Target::Keep,
                    ),
                ],
            }),
            Block::Step(Step::new(StepKind::Cooldown, StepEnd::Open, Target::Keep)),
        ],
    )
}

fn text(workouts: &[&Workout]) -> String {
    String::from_utf8(export(workouts).expect("exported")).expect("utf-8")
}

/// The file with one workout whose blocks are `blocks` (JSON).
fn file_with_blocks(blocks: &str) -> String {
    format!(
        r#"{{"format":"fennecpace-workouts","version":1,"workouts":[{{"name":"W","blocks":{blocks}}}]}}"#
    )
}

/// The outcome of the only workout of `text`.
fn only(text: &str) -> Result<Vec<Block>, String> {
    let file = parse(text).expect("the file passes");
    assert_eq!(file.workouts.len(), 1);
    file.workouts.into_iter().next().expect("one").blocks
}

fn one_step(fields: &str) -> String {
    file_with_blocks(&format!(r#"[{{"step":{{"kind":"work",{fields}}}}}]"#))
}

#[test]
fn one_workout_round_trips_without_its_id() {
    let hills = hills();
    let text = text(&[&hills]);
    assert!(text.starts_with("{\n  \"format\": \"fennecpace-workouts\",\n  \"version\": 1,"));
    assert!(!text.contains("1234"), "no id: {text}");
    let file = parse(&text).expect("parsed");
    assert_eq!(
        file.workouts,
        [Incoming {
            name: "Hills".to_owned(),
            blocks: Ok(hills.blocks),
            paced: None,
        }]
    );
}

#[test]
fn several_workouts_round_trip_in_order() {
    let a = hills();
    let b = workout("Easy", vec![Block::Step(step(speed(900)))]);
    let file = parse(&text(&[&a, &b, &a])).expect("parsed");
    let names: Vec<_> = file.workouts.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["Hills", "Easy", "Hills"]);
    assert_eq!(file.workouts[1].blocks, Ok(b.blocks));
}

#[test]
fn the_file_holds_workouts_only() {
    let text = text(&[&hills()]);
    let value: serde_json::Value = serde_json::from_str(&text).expect("json");
    let keys: Vec<_> = value.as_object().expect("object").keys().cloned().collect();
    assert_eq!(keys, ["format", "version", "workouts"]);
    let workout = &value["workouts"][0];
    let keys: Vec<_> = workout
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    assert_eq!(keys, ["blocks", "name"]);
}

#[test]
fn file_name_has_its_own_extension_and_kind() {
    let name = file_name(UnixMillis(1_796_801_415_000), None);
    assert_eq!(name, "fennecpace-workouts-20261209-073015Z.fpworkouts");
    assert!(is_workout_file_name(&name));
    assert!(!is_workout_file_name(
        "fennecpace-data-20261209-073015.json"
    ));
    assert!(!is_workout_file_name(".fpworkouts"));
    assert!(is_workout_file_name("from coach.FPWORKOUTS"));
}

#[test]
fn whole_file_failures_say_what_is_wrong() {
    let cases = [
        ("", "the file is empty"),
        ("  \n", "the file is empty"),
        (
            r#"{"format":"fennecpace-workouts","version":1,"work"#,
            "the file is cut short",
        ),
        (
            r#"{"format":"other","version":1,"workouts":[]}"#,
            "this is not a FennecPace workout file",
        ),
        ("[1, 2]", "this is not a FennecPace workout file"),
        (
            r#"{"format":"fennecpace-workouts","version":6,"workouts":[]}"#,
            "the file comes from a newer FennecPace (workout file version 6); update the app first",
        ),
        (
            r#"{"format":"fennecpace-workouts","version":1,"workouts":[]}"#,
            "the file holds no workout",
        ),
    ];
    for (text, expected) in cases {
        let error = parse(text).expect_err(text);
        assert!(error.starts_with(expected), "{text}: {error}");
    }
    // Keys the format does not have: refused, so a file never carries more than workouts.
    let extra = r#"{"format":"fennecpace-workouts","version":1,"settings":{},"workouts":[]}"#;
    assert!(
        parse(extra)
            .expect_err("extra")
            .starts_with("the file is damaged")
    );
}

#[test]
fn a_data_file_is_refused_with_a_sentence_and_the_reverse() {
    let error = parse(r#"{"format":"fennecpace-data","version":1}"#).expect_err("data file");
    assert_eq!(
        error,
        "this is a FennecPace data file with all your data, not a workout file. Import it under \
         Settings, Data."
    );
    let error = crate::backup::parse(&text(&[&hills()])).expect_err("workout file");
    assert_eq!(
        error,
        "this is a FennecPace workout file, not a data file. Import it in Workouts with Import \
         workouts."
    );
}

#[test]
fn the_number_of_workouts_is_bounded() {
    let w = workout("W", vec![Block::Step(step(speed(800)))]);
    let at_max: Vec<&Workout> = std::iter::repeat_n(&w, MAX_WORKOUTS).collect();
    assert_eq!(
        parse(&text(&at_max)).expect("at max").workouts.len(),
        MAX_WORKOUTS
    );
    let mut past = at_max;
    past.push(&w);
    assert_eq!(
        export(&past).expect_err("export past"),
        "at most 100 workouts fit in one file"
    );
    // A file written by hand with one more.
    let one = r#"{"name":"W","blocks":[{"step":{"kind":"work","end":"open","target":"keep"}}]}"#;
    let many = vec![one; MAX_WORKOUTS + 1].join(",");
    let text = format!(r#"{{"format":"fennecpace-workouts","version":1,"workouts":[{many}]}}"#);
    assert_eq!(
        parse(&text).expect_err("past max"),
        "the file holds 101 workouts; at most 100 can be imported at once"
    );
}

#[test]
fn the_file_size_is_bounded() {
    let dir = scratch(line!());
    let at_max = dir.join("at-max.fpworkouts");
    let head = r#"{"format":"fennecpace-workouts","version":1,"workouts":[{"name":"W","blocks":[{"step":{"kind":"work","end":"open","target":"keep"}}]}]}"#;
    let pad = usize::try_from(MAX_FILE_BYTES).expect("fits") - head.len();
    let content = format!("{head}{}", " ".repeat(pad));
    std::fs::write(&at_max, &content).expect("written");
    assert_eq!(read(&at_max).expect("at max").workouts.len(), 1);
    let past = dir.join("past.fpworkouts");
    std::fs::write(&past, format!("{content} ")).expect("written");
    assert_eq!(
        read(&past).expect_err("past max"),
        "the file is too big for a workout file (5 MB; at most 4 MB)"
    );
    let binary = dir.join("binary.fpworkouts");
    std::fs::write(&binary, [0xff, 0xfe, 0x00]).expect("written");
    assert_eq!(
        read(&binary).expect_err("binary"),
        "this is not a FennecPace workout file (not text)"
    );
}

#[test]
fn steps_per_workout_are_bounded() {
    let step = r#"{"step":{"kind":"work","end":"open","target":"keep"}}"#;
    let blocks = |n: usize| format!("[{}]", vec![step; n].join(","));
    assert_eq!(
        only(&file_with_blocks(&blocks(MAX_STEPS)))
            .expect("max")
            .len(),
        MAX_STEPS
    );
    assert_eq!(
        only(&file_with_blocks(&blocks(MAX_STEPS + 1))),
        Err("it has 501 steps; at most 500 are allowed".to_owned())
    );
    assert_eq!(
        only(&file_with_blocks("[]")),
        Err("it has no steps".to_owned())
    );
}

#[test]
fn repeat_counts_and_nesting_are_bounded() {
    let repeat = |count: u32| {
        file_with_blocks(&format!(
            r#"[{{"repeat":{{"count":{count},"skip-last-recovery":false,"steps":[{{"kind":"work","end":"open","target":"keep"}}]}}}}]"#
        ))
    };
    assert!(only(&repeat(u32::from(MAX_REPEAT_COUNT))).is_ok());
    assert_eq!(
        only(&repeat(u32::from(MAX_REPEAT_COUNT) + 1)),
        Err("a repeat group runs 1000 times; at most 999 are allowed".to_owned())
    );
    assert_eq!(only(&repeat(0)), Err("a repeat count of 0".to_owned()));
    // Past the type: the workout is not importable, the file still is.
    assert!(
        only(&repeat(70_000))
            .expect_err("u16")
            .starts_with("it cannot be read")
    );
    let nested = file_with_blocks(
        r#"[{"repeat":{"count":2,"skip-last-recovery":false,"steps":[{"repeat":{"count":2,"skip-last-recovery":false,"steps":[]}}]}}]"#,
    );
    assert!(
        only(&nested)
            .expect_err("nested")
            .starts_with("it cannot be read")
    );
    let empty =
        file_with_blocks(r#"[{"repeat":{"count":2,"skip-last-recovery":false,"steps":[]}}]"#);
    assert_eq!(only(&empty), Err("a repeat group has no steps".to_owned()));
}

#[test]
fn names_and_notes_are_bounded() {
    let named = |name: &str| {
        format!(
            r#"{{"format":"fennecpace-workouts","version":1,"workouts":[{{"name":{},"blocks":[{{"step":{{"kind":"work","end":"open","target":"keep"}}}}]}}]}}"#,
            serde_json::to_string(name).expect("json")
        )
    };
    let at_max = "é".repeat(MAX_NAME_CHARS);
    assert!(only(&named(&at_max)).is_ok());
    let past = "é".repeat(MAX_NAME_CHARS + 1);
    let file = parse(&named(&past)).expect("file");
    assert_eq!(
        file.workouts[0].blocks,
        Err("its name is longer than 60 characters".to_owned())
    );
    assert_eq!(
        file.workouts[0].name.chars().count(),
        MAX_NAME_CHARS,
        "shown cut"
    );
    assert_eq!(
        only(&named("a\u{1b}[2Jb")),
        Err("its name holds control characters".to_owned())
    );
    let note = |n: usize| {
        one_step(&format!(
            r#""end":"open","target":"keep","note":"{}""#,
            "n".repeat(n)
        ))
    };
    assert!(only(&note(MAX_NOTE_CHARS)).is_ok());
    assert_eq!(
        only(&note(MAX_NOTE_CHARS + 1)),
        Err("its note is longer than 120 characters".to_owned())
    );
}

#[test]
fn step_lengths_are_bounded() {
    let time = |ms: u64| one_step(&format!(r#""end":{{"time-ms":{ms}}},"target":"keep""#));
    assert!(only(&time(MAX_STEP_TIME_MS)).is_ok());
    let too_long = Err("a step's time is 0 or longer than 24 hours".to_owned());
    assert_eq!(only(&time(MAX_STEP_TIME_MS + 1)), too_long);
    assert_eq!(only(&time(0)), too_long);
    let distance = |m: u32| one_step(&format!(r#""end":{{"distance-m":{m}}},"target":"keep""#));
    assert!(only(&distance(MAX_STEP_DISTANCE_M)).is_ok());
    let too_far = Err("a step's distance is 0 or longer than 1000 km".to_owned());
    assert_eq!(only(&distance(MAX_STEP_DISTANCE_M + 1)), too_far);
    assert_eq!(only(&distance(0)), too_far);
}

#[test]
fn speeds_paces_and_inclines_are_bounded_generously() {
    let target = |t: &str| one_step(&format!(r#""end":"open","target":{t}"#));
    // 40 km/h and more is a real machine; 60.0 km/h is the bound.
    assert!(only(&target(r#"{"speed-centi-kmh":4000}"#)).is_ok());
    assert!(only(&target(r#"{"speed-centi-kmh":6000}"#)).is_ok());
    assert_eq!(
        only(&target(r#"{"speed-centi-kmh":6001}"#)),
        Err("a step asks for more than 60 km/h".to_owned())
    );
    assert!(only(&target(r#"{"pace-s-per-km":60}"#)).is_ok());
    assert!(only(&target(r#"{"pace-s-per-km":3600}"#)).is_ok());
    let pace_error = |p: &str| {
        Err(format!(
            "a step asks for a pace of {p}; paces from 1:00 /km to 60:00 /km are allowed"
        ))
    };
    assert_eq!(
        only(&target(r#"{"pace-s-per-km":59}"#)),
        pace_error("0:59 /km")
    );
    assert_eq!(
        only(&target(r#"{"pace-s-per-km":3601}"#)),
        pace_error("60:01 /km")
    );
    let incline = |d: i32| {
        one_step(&format!(
            r#""end":"open","target":"keep","incline-deci-percent":{d}"#
        ))
    };
    assert!(only(&incline(i32::from(MAX_INCLINE_DECI))).is_ok());
    assert!(only(&incline(i32::from(MIN_INCLINE_DECI))).is_ok());
    assert_eq!(
        only(&incline(i32::from(MAX_INCLINE_DECI) + 1)),
        Err("a step asks for an incline of 60.1 %; −30 % to 60 % are allowed".to_owned())
    );
    assert_eq!(
        only(&incline(i32::from(MIN_INCLINE_DECI) - 1)),
        Err("a step asks for an incline of −30.1 %; −30 % to 60 % are allowed".to_owned())
    );
    // Not integers of the unit: fractions, negatives, NaN or infinities do not parse.
    for bad in [
        r#"{"speed-centi-kmh":1200.5}"#,
        r#"{"speed-centi-kmh":-5}"#,
        r#"{"speed-centi-kmh":NaN}"#,
        r#"{"speed-centi-kmh":Infinity}"#,
        r#"{"speed-centi-kmh":1e400}"#,
    ] {
        let outcome = parse(&target(bad))
            .map(|f| f.workouts[0].blocks.clone())
            .unwrap_or_else(Err);
        assert!(outcome.is_err(), "{bad}");
    }
}

#[test]
fn a_named_pace_cannot_be_shared() {
    let named = workout(
        "Named",
        vec![Block::Step(step(Target::Named(PaceId::from_u128(7))))],
    );
    assert_eq!(
        export(&[&named]).expect_err("named"),
        "“Named” cannot be shared: a step uses a named pace, which only the app it came from knows"
    );
    let file = one_step(r#""end":"open","target":{"named":"00000000000000000000000000000007"}"#);
    assert!(only(&file).expect_err("named").contains("named pace"));
}

#[test]
fn one_bad_workout_does_not_refuse_the_file() {
    let good =
        r#"{"name":"Good","blocks":[{"step":{"kind":"work","end":"open","target":"keep"}}]}"#;
    let bad =
        r#"{"name":"Bad","blocks":[{"step":{"kind":"sprint","end":"open","target":"keep"}}]}"#;
    let junk = r#"{"blocks":7}"#;
    let text = format!(
        r#"{{"format":"fennecpace-workouts","version":1,"workouts":[{good},{bad},{junk}]}}"#
    );
    let file = parse(&text).expect("the file passes");
    assert!(file.workouts[0].blocks.is_ok());
    assert_eq!(file.workouts[1].name, "Bad");
    assert!(
        file.workouts[1]
            .blocks
            .as_ref()
            .expect_err("bad")
            .starts_with("it cannot be read")
    );
    assert_eq!(file.workouts[2].name, "Workout 3");
    assert!(file.workouts[2].blocks.is_err());
}

#[test]
fn files_are_listed_by_extension() {
    let dir = scratch(line!());
    std::fs::write(dir.join("coach.fpworkouts"), "{}").expect("written");
    std::fs::write(dir.join("fennecpace-data-1.json"), "{}").expect("written");
    std::fs::write(dir.join("Race.ZWO"), "").expect("written");
    std::fs::write(dir.join("run.fprun"), "{}").expect("written");
    let found = list_files(&[dir.clone(), dir.join("missing")]);
    let mut names: Vec<_> = found
        .iter()
        .map(|f| {
            f.path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names, ["Race.ZWO", "coach.fpworkouts"]);
}

#[test]
fn export_refuses_what_the_import_would() {
    let empty = workout("Empty", vec![]);
    assert_eq!(
        export(&[&empty]).expect_err("empty"),
        "“Empty” cannot be shared: it has no steps"
    );
    assert_eq!(export(&[]).expect_err("none"), "no workout chosen");
    let fast = workout("Fast", vec![Block::Step(step(speed(6001)))]);
    assert!(export(&[&fast]).is_err());
    match parse(&text(&[&hills()])) {
        Ok(file) => assert!(file.workouts[0].blocks.is_ok()),
        Err(e) => panic!("{e}"),
    }
}

fn zone(zone: ZoneRef, centi: u16) -> Target {
    Target::Zone {
        zone,
        speed: Speed::from_centi_kmh(centi),
    }
}

/// A file as the app wrote it before the pace zones (version 1), byte for byte.
const VERSION_1_SAMPLE: &str = r#"{
  "format": "fennecpace-workouts",
  "version": 1,
  "workouts": [
    {
      "name": "Coach's 400s",
      "blocks": [
        {
          "step": {
            "kind": "warmup",
            "end": {
              "time-ms": 600000
            },
            "target": {
              "pace-s-per-km": 450
            }
          }
        },
        {
          "step": {
            "kind": "work",
            "end": {
              "distance-m": 400
            },
            "target": {
              "speed-centi-kmh": 1500
            }
          }
        }
      ]
    }
  ]
}
"#;

/// A file with pace zones (version 2) as this app writes it, byte for byte.
const VERSION_2_SAMPLE: &str = r#"{
  "format": "fennecpace-workouts",
  "version": 2,
  "workouts": [
    {
      "name": "5 x 1 km at threshold",
      "blocks": [
        {
          "step": {
            "kind": "work",
            "end": {
              "time-ms": 60000
            },
            "target": {
              "zone": {
                "key": "threshold",
                "speed-centi-kmh": 1358
              }
            }
          }
        },
        {
          "step": {
            "kind": "work",
            "end": {
              "time-ms": 60000
            },
            "target": {
              "zone": {
                "id": "00000000000000000000000000000003",
                "speed-centi-kmh": 1146
              }
            }
          }
        }
      ]
    }
  ]
}
"#;

fn zone_workout() -> Workout {
    workout(
        "5 x 1 km at threshold",
        vec![
            Block::Step(step(zone(ZoneRef::Builtin(ZoneKey::Threshold), 1358))),
            Block::Step(step(zone(ZoneRef::Custom(ZoneId::from_u128(3)), 1146))),
        ],
    )
}

/// What the reader of an app from before the pace zones does with a file's version: its
/// rule, copied from that reader (it knew version 1 only). `None`: it reads on.
fn old_reader_refuses(text: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Head {
        version: u64,
    }
    let head: Head = serde_json::from_str(text).expect("a head");
    (head.version > 1).then(|| {
        format!(
            "the file comes from a newer FennecPace (workout file version {}); update the app \
             first",
            head.version
        )
    })
}

#[test]
fn a_version_1_file_still_imports() {
    let file = parse(VERSION_1_SAMPLE).expect("parsed");
    assert_eq!(file.workouts.len(), 1);
    assert_eq!(file.workouts[0].name, "Coach's 400s");
    let blocks = file.workouts[0].blocks.clone().expect("importable");
    assert_eq!(blocks.len(), 2);
    // And a workout without zones is still written as version 1, byte for byte, so an app
    // from before the zones imports it.
    let again = workout("Coach's 400s", blocks);
    assert_eq!(text(&[&again]), VERSION_1_SAMPLE);
    assert_eq!(old_reader_refuses(VERSION_1_SAMPLE), None);
}

#[test]
fn a_zone_step_makes_a_version_2_file_that_an_older_app_refuses_by_its_version() {
    let written = text(&[&zone_workout()]);
    assert_eq!(written, VERSION_2_SAMPLE);
    // The older reader stops at the version, with its "update the app first" sentence; it
    // never gets to a target it does not know.
    assert_eq!(
        old_reader_refuses(&written).as_deref(),
        Some(
            "the file comes from a newer FennecPace (workout file version 2); update the app \
             first"
        )
    );
    // One workout with a zone makes the whole file version 2.
    let mixed = text(&[&hills(), &zone_workout()]);
    assert!(mixed.contains("\"version\": 2,"));
}

#[test]
fn a_version_2_file_keeps_built_in_zones_and_fixes_the_senders_own() {
    let file = parse(VERSION_2_SAMPLE).expect("parsed");
    let mut blocks = file.workouts[0].blocks.clone().expect("importable");
    assert_eq!(blocks, zone_workout().blocks, "read as written");
    let zones = foreign_zones_fixed(&mut blocks);
    assert_eq!(
        zones,
        ZoneUse {
            builtin: 1,
            foreign: 1
        }
    );
    // The built-in zone stays a zone (the receiver's zone table gives it its speed); the
    // sender's own zone is a fixed speed with the sender's value, to 0.1 km/h.
    assert_eq!(
        blocks,
        [
            Block::Step(step(zone(ZoneRef::Builtin(ZoneKey::Threshold), 1358))),
            Block::Step(step(speed(1150))),
        ]
    );
    // Without zone steps nothing is counted and nothing changes.
    let mut plain = hills().blocks;
    assert_eq!(foreign_zones_fixed(&mut plain), ZoneUse::default());
    assert_eq!(plain, hills().blocks);
}

#[test]
fn a_zone_in_a_file_that_calls_itself_version_1_is_not_imported() {
    let text = VERSION_2_SAMPLE.replace("\"version\": 2", "\"version\": 1");
    assert_eq!(
        only(&text),
        Err("a step asks for a pace zone, which a version 1 workout file cannot hold".to_owned())
    );
}

#[test]
fn a_zone_target_is_bounded_and_must_be_a_zone() {
    let file = |zone: &str| {
        one_step(&format!(r#""end":"open","target":{{"zone":{zone}}}"#))
            .replace(r#""version":1"#, r#""version":2"#)
    };
    // The lowest and the highest speed a zone step may carry.
    for speed in [1, MAX_SPEED_CENTI_KMH] {
        assert!(
            only(&file(&format!(
                r#"{{"key":"sprint","speed-centi-kmh":{speed}}}"#
            )))
            .is_ok(),
            "{speed}"
        );
    }
    // Zero (a zone step is never without a speed), one past the highest, more than fits.
    for speed in ["0", "6001", "65536", "-1", "10.5"] {
        assert!(
            only(&file(&format!(
                r#"{{"key":"sprint","speed-centi-kmh":{speed}}}"#
            )))
            .is_err(),
            "{speed}"
        );
    }
    for zone in [
        r#"{"key":"marathon","speed-centi-kmh":1000}"#,
        r#"{"key":"Sprint","speed-centi-kmh":1000}"#,
        r#"{"key":"","speed-centi-kmh":1000}"#,
        r#"{"speed-centi-kmh":1000}"#,
        r#"{"id":"3","speed-centi-kmh":1000}"#,
        r#"{"key":"sprint","id":"00000000000000000000000000000003","speed-centi-kmh":1000}"#,
        r#"{"key":"sprint","speed-centi-kmh":1000,"name":"x"}"#,
        r#"{"key":"sprint"}"#,
        r#""sprint""#,
    ] {
        assert!(only(&file(zone)).is_err(), "{zone}");
    }
}

/// Warm-up, 3 × (4 × (work + recover) + recover).
fn sets() -> Workout {
    workout(
        "Sets",
        vec![
            Block::Step(step(speed(800))),
            Block::Outer(OuterRepeat {
                count: NonZeroU16::new(3).expect("3"),
                skip_last_recovery: true,
                blocks: vec![
                    Block::Repeat(Repeat {
                        count: NonZeroU16::new(4).expect("4"),
                        skip_last_recovery: true,
                        steps: vec![step(speed(1600)), step(speed(900))],
                    }),
                    Block::Step(step(speed(700))),
                ],
            }),
        ],
    )
}

/// One workout whose only block is an outer group with `inside` (JSON) in a `version` file.
fn outer_file(version: u32, count: u32, inside: &str) -> String {
    format!(
        r#"{{"format":"fennecpace-workouts","version":{version},"workouts":[{{"name":"W","blocks":[{{"outer":{{"count":{count},"skip-last-recovery":true,"blocks":{inside}}}}}]}}]}}"#
    )
}

const ONE_STEP: &str = r#"[{"step":{"kind":"work","end":"open","target":"keep"}}]"#;

#[test]
fn an_outer_group_makes_a_version_3_file_that_an_older_app_refuses_by_its_version() {
    let written = text(&[&sets()]);
    assert!(written.contains("\"version\": 3,"), "{written}");
    assert_eq!(
        old_reader_refuses(&written).as_deref(),
        Some(
            "the file comes from a newer FennecPace (workout file version 3); update the app \
             first"
        )
    );
    let file = parse(&written).expect("parsed");
    assert_eq!(file.workouts[0].blocks, Ok(sets().blocks));
    // One workout with an outer group makes the whole file version 3, zones or not.
    assert!(text(&[&hills(), &zone_workout(), &sets()]).contains("\"version\": 3,"));
}

#[test]
fn a_step_without_a_target_makes_a_version_4_file_without_the_walking_speed() {
    let no_target = |centi| {
        let target = Target::NoTarget {
            speed: Speed::from_centi_kmh(centi),
        };
        workout("Sprints", vec![Block::Step(step(target))])
    };
    let written = text(&[&sets(), &no_target(450)]);
    assert!(written.contains("\"version\": 4,"), "{written}");
    assert!(written.contains("\"target\": \"no-target\""), "{written}");
    let file = parse(&written).expect("parsed");
    assert_eq!(file.workouts[1].blocks, Ok(no_target(300).blocks));
    // A file that calls itself older does not hold one.
    let older = written.replace("\"version\": 4,", "\"version\": 3,");
    let file = parse(&older).expect("parsed");
    assert!(file.workouts[0].blocks.is_ok());
    assert_eq!(
        file.workouts[1].blocks,
        Err("a step has no target, which a version 3 workout file cannot hold".to_owned())
    );
}

#[test]
fn an_outer_group_in_a_file_of_an_older_version_is_not_imported() {
    for version in [1, 2] {
        assert_eq!(
            only(&outer_file(version, 2, ONE_STEP)),
            Err(format!(
                "a repeat group holds a repeat group, which a version {version} workout file \
                 cannot hold"
            ))
        );
    }
    assert!(only(&outer_file(3, 2, ONE_STEP)).is_ok());
}

#[test]
fn outer_groups_are_bounded_like_repeat_groups_and_go_no_deeper() {
    assert!(only(&outer_file(3, u32::from(MAX_REPEAT_COUNT), ONE_STEP)).is_ok());
    assert_eq!(
        only(&outer_file(3, u32::from(MAX_REPEAT_COUNT) + 1, ONE_STEP)),
        Err("a repeat group runs 1000 times; at most 999 are allowed".to_owned())
    );
    assert_eq!(
        only(&outer_file(3, 0, ONE_STEP)),
        Err("a repeat count of 0".to_owned())
    );
    assert_eq!(
        only(&outer_file(3, 2, "[]")),
        Err("a repeat group has no steps".to_owned())
    );
    let deeper = r#"[{"outer":{"count":2,"skip-last-recovery":true,"blocks":[]}}]"#;
    assert_eq!(
        only(&outer_file(3, 2, deeper)),
        Err("repeat groups nested more than two levels".to_owned())
    );
    // The checks of a step and of a repeat group hold inside an outer group too.
    let empty_repeat = r#"[{"repeat":{"count":2,"skip-last-recovery":false,"steps":[]}}]"#;
    assert_eq!(
        only(&outer_file(3, 2, empty_repeat)),
        Err("a repeat group has no steps".to_owned())
    );
    let big_repeat = r#"[{"repeat":{"count":1000,"skip-last-recovery":false,"steps":[{"kind":"work","end":"open","target":"keep"}]}}]"#;
    assert_eq!(
        only(&outer_file(3, 2, big_repeat)),
        Err("a repeat group runs 1000 times; at most 999 are allowed".to_owned())
    );
    assert!(
        export(&[&workout(
            "Deep",
            vec![Block::Outer(OuterRepeat {
                count: NonZeroU16::MIN,
                skip_last_recovery: true,
                blocks: vec![Block::Outer(OuterRepeat {
                    count: NonZeroU16::MIN,
                    skip_last_recovery: true,
                    blocks: vec![Block::Step(step(speed(800)))],
                })],
            })],
        )])
        .is_err()
    );
}

#[test]
fn a_route_makes_a_version_5_file_and_comes_back_whole() {
    let hill = crate::test_route::on_hill();
    let written = text(&[&hill]);
    assert!(written.contains("\"version\": 5,"), "{written}");
    let file = parse(&written).expect("parsed");
    assert_eq!(file.workouts[0].blocks, Ok(hill.blocks));
    let older = written.replace("\"version\": 5,", "\"version\": 4,");
    assert!(parse(&older).expect("parsed").workouts[0].blocks.is_err());
}
