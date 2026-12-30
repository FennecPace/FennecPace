#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use super::*;
use fennecpace_core::workout::model::OuterRepeat;
use fennecpace_core::workout::zones::{ZoneKey, ZoneRef};

/// 5:00 /km: 12.0 km/h is 100 %.
const FIVE: RacePace = ten_km(300);

const fn ten_km(secs: u16) -> RacePace {
    RacePace {
        race: Race::TenKm,
        pace: Pace::from_secs_per_km(secs),
    }
}

fn mins(m: u64) -> StepEnd {
    StepEnd::Time(Duration::from_secs(m * 60))
}

fn metres(m: u32) -> StepEnd {
    StepEnd::Distance(Distance::from_metres(m))
}

fn kmh(centi: u16) -> Target {
    Target::Speed(Speed::from_centi_kmh(centi))
}

fn step(kind: StepKind, end: StepEnd, target: Target) -> Block {
    Block::Step(Step::new(kind, end, target))
}

fn times(count: u16, steps: Vec<Step>, skip: bool) -> Repeat {
    Repeat {
        count: NonZeroU16::new(count).expect("not zero"),
        steps,
        skip_last_recovery: skip,
    }
}

fn workout(blocks: Vec<Block>) -> Workout {
    Workout {
        id: WorkoutId::from_u128(1),
        name: "Test".to_owned(),
        blocks,
    }
}

fn written(blocks: Vec<Block>, own: RacePace) -> String {
    String::from_utf8(export(&workout(blocks), own).expect("exported")).expect("text")
}

fn file(kind: &str, steps: &str) -> String {
    format!(
        "<workout_file><name>N</name><sportType>run</sportType>\
         <durationType>{kind}</durationType><workout>{steps}</workout></workout_file>"
    )
}

fn read_blocks(kind: &str, steps: &str) -> Result<Vec<Block>, String> {
    parse(&file(kind, steps))?.blocks(FIVE)
}

fn speeds(blocks: &[Block]) -> Vec<u16> {
    blocks
        .iter()
        .flat_map(Block::steps)
        .map(|s| match s.target {
            Target::Speed(v) => v.centi_kmh(),
            _ => 0,
        })
        .collect()
}

#[test]
fn names() {
    assert!(is_zwo_file_name("a.ZWO"));
    assert!(!is_zwo_file_name(".zwo"));
    assert!(!is_zwo_file_name("a.xml"));
    assert_eq!(file_name("5 x 1 km (hard)!"), "5-x-1-km-hard.zwo");
    assert_eq!(file_name("../../etc"), "etc.zwo");
    assert_eq!(file_name("走る"), "workout.zwo");
}

#[test]
fn the_same_speed_is_another_share_for_another_runner() {
    let run = || vec![step(StepKind::Work, mins(10), kmh(1200))];
    assert!(
        written(run(), FIVE)
            .contains("<SteadyState Duration=\"600\" Power=\"1.000000\" pace=\"2\"/>")
    );
    assert!(written(run(), ten_km(240)).contains("Power=\"0.800000\""));
}

#[test]
fn a_plain_workout_comes_back_as_it_was() {
    let blocks = vec![
        step(StepKind::Warmup, mins(10), kmh(830)),
        Block::Repeat(times(
            4,
            vec![
                Step::new(StepKind::Work, mins(3), kmh(1470)),
                Step::new(StepKind::Recover, mins(2), kmh(710)),
            ],
            false,
        )),
        step(StepKind::Cooldown, mins(5), kmh(790)),
    ];
    // At every pace the setting takes, so rounding never moves a speed.
    for secs in PACE_BOUNDS.0..=PACE_BOUNDS.1 {
        let pace = ten_km(secs);
        let read = parse(&written(blocks.clone(), pace)).expect("read");
        assert_eq!(read.name, "Test");
        assert_eq!(read.blocks(pace), Ok(blocks.clone()), "{secs}");
    }
}

#[test]
fn a_workout_by_distance_stays_by_distance() {
    let blocks = vec![step(StepKind::Work, metres(1500), kmh(1200))];
    assert!(changes(&workout(blocks.clone())).is_empty());
    let text = written(blocks.clone(), FIVE);
    assert!(text.contains("<durationType>distance</durationType>"));
    assert_eq!(parse(&text).expect("read").blocks(FIVE), Ok(blocks));
}

#[test]
fn a_mixed_workout_is_written_by_time() {
    let blocks = vec![
        step(StepKind::Work, mins(1), kmh(600)),
        step(StepKind::Work, metres(1000), kmh(1200)),
        step(StepKind::Work, StepEnd::Open, Target::Keep),
    ];
    assert_eq!(changes(&workout(blocks.clone())).len(), 2);
    let text = written(blocks, FIVE);
    assert!(
        text.contains("Duration=\"300\" Power=\"1.000000\""),
        "{text}"
    );
    // The open step keeps the speed before it.
    assert_eq!(
        text.matches("Duration=\"300\" Power=\"1.000000\"").count(),
        2
    );
}

#[test]
fn a_step_that_keeps_an_unknown_speed_is_free() {
    let text = written(vec![step(StepKind::Work, metres(1000), Target::Keep)], FIVE);
    assert!(text.contains("<FreeRide Duration=\"1000\""), "{text}");
    let zero = written(vec![step(StepKind::Work, mins(1), kmh(0))], FIVE);
    assert!(zero.contains("<FreeRide Duration=\"60\""), "{zero}");
}

#[test]
fn other_groups_are_written_out_and_the_skipped_recovery_is_left_out() {
    let on = Step::new(StepKind::Work, mins(1), kmh(1500));
    let off = Step::new(StepKind::Recover, mins(1), kmh(600));
    let inner = times(2, vec![on, off.clone()], true);
    let text = written(vec![Block::Repeat(inner.clone())], FIVE);
    assert_eq!(text.matches("<SteadyState").count(), 3);
    assert!(!text.contains("IntervalsT"));
    let nested = Block::Outer(OuterRepeat {
        count: NonZeroU16::new(3).expect("not zero"),
        blocks: vec![Block::Repeat(inner), Block::Step(off)],
        skip_last_recovery: false,
    });
    assert_eq!(
        written(vec![nested], FIVE).matches("<SteadyState").count(),
        12
    );
}

#[test]
fn the_number_of_steps_written_is_bounded() {
    let group = |count| {
        vec![Block::Repeat(times(
            count,
            vec![Step::new(StepKind::Work, mins(1), kmh(1000)); 4],
            false,
        ))]
    };
    assert!(export(&workout(group(250)), FIVE).is_ok());
    let refused = export(&workout(group(251)), FIVE).expect_err("too many");
    assert!(refused.contains("1004 steps"), "{refused}");
}

#[test]
fn incline_note_and_zone_are_carried() {
    let mut hill = Step::new(
        StepKind::Warmup,
        mins(1),
        Target::Zone {
            zone: ZoneRef::Builtin(ZoneKey::Easy),
            speed: Speed::from_centi_kmh(900),
        },
    )
    .with_incline(Incline::from_deci_percent(55));
    hill.note = Some("up & \"over\" <here>".to_owned());
    let text = written(vec![Block::Step(hill)], FIVE);
    assert!(text.contains(" Incline=\"0.055\""), "{text}");
    let read = parse(&text).expect("read").blocks(FIVE).expect("steps");
    let steps = read[0].steps();
    assert_eq!(steps[0].incline, Some(Incline::from_deci_percent(55)));
    assert_eq!(steps[0].note.as_deref(), Some("up & \"over\" <here>"));
    assert_eq!(steps[0].target, kmh(900));
}

#[test]
fn a_ramp_becomes_steps_that_add_up() {
    let read = read_blocks(
        "time",
        "<Warmup Duration=\"310\" PowerLow=\"0.5\" PowerHigh=\"1.0\" pace=\"2\"/>",
    )
    .expect("steps");
    assert_eq!(speeds(&read), [660, 780, 900, 1020, 1140]);
    let total: Duration = read
        .iter()
        .flat_map(Block::steps)
        .map(|s| match s.end {
            StepEnd::Time(t) => t,
            _ => Duration::ZERO,
        })
        .sum();
    assert_eq!(total, Duration::from_secs(310));
    // Shorter than one piece: one step. Long: ten at most.
    let ramp = |secs: u32| {
        read_blocks(
            "time",
            &format!("<Ramp Duration=\"{secs}\" PowerLow=\"1\" PowerHigh=\"0.5\"/>"),
        )
        .expect("steps")
        .len()
    };
    assert_eq!((ramp(1), ramp(3600)), (1, 10));
}

#[test]
fn each_race_pace_is_derived_from_the_10_km_pace() {
    let at = |pace: &str| {
        speeds(
            &read_blocks(
                "time",
                &format!("<SteadyState Duration=\"60\" Power=\"1\" pace=\"{pace}\"/>"),
            )
            .expect("steps"),
        )[0]
    };
    assert_eq!(
        ["0", "1", "2", "3", "4"].map(at),
        [1340, 1250, 1200, 1150, 1100]
    );
    // Junk is taken for the 10 km.
    assert_eq!(["5", "8268", "-256", ""].map(at), [1200; 4]);
}

#[test]
fn the_estimate_follows_the_threshold_pace_and_keeps_the_bounds() {
    let from = |secs| estimate(Pace::from_secs_per_km(secs)).secs_per_km();
    // An hour at 6:00 /km is 10 km.
    assert_eq!(from(360), 360);
    assert_eq!(from(265), 260);
    assert_eq!(from(420), 424);
    assert_eq!((from(150), from(900)), PACE_BOUNDS);
}

#[test]
fn what_is_no_such_file_is_refused() {
    for (text, why) in [
        ("", "empty"),
        ("{}", "not a Zwift workout file"),
        ("<a/>", "not a Zwift workout file"),
        ("<workout_file>", "not a Zwift workout file"),
        (
            "<!DOCTYPE a [<!ENTITY b \"c\">]><workout_file/>",
            "not a Zwift workout file",
        ),
        ("<workout_file/>", "not a running workout"),
        (
            "<workout_file><sportType>bike</sportType></workout_file>",
            "not a running workout",
        ),
        (&file("time", ""), "no steps"),
        (&file("beats", ""), "does not know"),
        (&file("time", "<Dance Duration=\"1\"/>"), "Dance"),
    ] {
        let refused = parse(text).expect_err(text);
        assert!(refused.contains(why), "{text}: {refused}");
    }
}

#[test]
fn steps_with_unusable_numbers_are_refused() {
    for step in [
        "<SteadyState Power=\"1\"/>",
        "<SteadyState Duration=\"0\" Power=\"1\"/>",
        "<SteadyState Duration=\"-5\" Power=\"1\"/>",
        "<SteadyState Duration=\"NaN\" Power=\"1\"/>",
        "<SteadyState Duration=\"60\"/>",
        "<SteadyState Duration=\"60\" Power=\"inf\"/>",
        "<SteadyState Duration=\"60\" Power=\"9\"/>",
        "<SteadyState Duration=\"86401\" Power=\"1\"/>",
        "<IntervalsT Repeat=\"0\" OnDuration=\"1\" OffDuration=\"1\" OnPower=\"1\" OffPower=\"1\"/>",
        "<IntervalsT Repeat=\"1000\" OnDuration=\"1\" OffDuration=\"1\" OnPower=\"1\" OffPower=\"1\"/>",
        "<IntervalsT Repeat=\"65536\" OnDuration=\"1\" OffDuration=\"1\" OnPower=\"1\" OffPower=\"1\"/>",
    ] {
        assert!(read_blocks("time", step).is_err(), "{step}");
    }
}

#[test]
fn texts_are_made_safe_and_a_share_of_nothing_still_moves() {
    let long = "x".repeat(500);
    let text = file(
        "time",
        &format!(
            "<SteadyState Duration=\"60\" Power=\"0\"><textevent timeoffset=\"0\" \
             message=\"a&#10;b{long}\"/></SteadyState>"
        ),
    )
    .replace("<name>N", &format!("<name>{long}"));
    let read = parse(&text).expect("read");
    assert_eq!(read.name.chars().count(), MAX_NAME_CHARS);
    let blocks = read.blocks(FIVE).expect("steps");
    assert_eq!(speeds(&blocks), [10]);
    let note = blocks[0].steps()[0].note.clone().expect("note");
    assert!(note.starts_with("a bx"));
    assert_eq!(note.chars().count(), MAX_NOTE_CHARS);
}

/// The inclines the deck has during the steps, repeats written out.
fn deck(blocks: &[Block]) -> Vec<Option<i16>> {
    let mut at = None;
    Plan::new(&workout(blocks.to_vec()))
        .steps()
        .map(|planned| {
            at = planned.step.incline.or(at);
            at.map(Incline::deci_percent)
        })
        .collect()
}

#[test]
fn the_deck_comes_down_again_after_a_hill() {
    let up = Step::new(StepKind::Work, mins(3), kmh(1000));
    let easy = Step::new(StepKind::Recover, mins(3), kmh(700));
    let hill = |deci| up.clone().with_incline(Incline::from_deci_percent(deci));
    let flat = easy.clone().with_incline(Incline::from_deci_percent(0));
    let end = step(StepKind::Cooldown, mins(5), kmh(700));
    for blocks in [
        vec![
            Block::Repeat(times(2, vec![hill(50), flat.clone()], false)),
            end.clone(),
        ],
        // The last recovery is left out: the deck stays up in the cool-down.
        vec![
            Block::Repeat(times(2, vec![hill(50), flat.clone()], true)),
            end.clone(),
        ],
        // A step and a group that keep the incline of the hill.
        vec![
            Block::Step(hill(30)),
            end.clone(),
            Block::Repeat(times(2, vec![up.clone(), easy.clone()], false)),
            Block::Step(flat.clone()),
            Block::Repeat(times(2, vec![up.clone(), easy.clone()], false)),
        ],
    ] {
        let read = parse(&written(blocks.clone(), FIVE))
            .expect("read")
            .blocks(FIVE)
            .expect("steps");
        assert_eq!(deck(&read), deck(&blocks));
    }
}

#[test]
fn a_step_without_an_incline_is_flat_after_a_hill_only() {
    let steady =
        |more: &str| format!("<SteadyState Duration=\"60\" Power=\"1\" pace=\"2\"{more}/>");
    let group = "<IntervalsT Repeat=\"2\" OnDuration=\"60\" OffDuration=\"60\" OnPower=\"1\" \
                 OffPower=\"0.5\" pace=\"2\"/>";
    let hill = steady(" Incline=\"0.04\"");
    let read = |steps: &str| deck(&read_blocks("time", steps).expect("steps"));
    assert_eq!(read(&steady("")), [None]);
    assert_eq!(read(&steady(" Incline=\"0\"")), [Some(0)]);
    assert_eq!(read(&steady(" Incline=\"NaN\"")), [None]);
    assert_eq!(read(&(hill.clone() + &steady(""))), [Some(40), Some(0)]);
    assert_eq!(
        read(&(hill + group)),
        [Some(40), Some(0), Some(0), Some(0), Some(0)]
    );
}

#[test]
fn every_race_writes_its_number_and_reads_back_the_same_speeds() {
    let blocks = vec![step(StepKind::Work, mins(1), kmh(1300))];
    for (index, race) in Race::ALL.into_iter().enumerate() {
        let own = RacePace {
            race,
            pace: Pace::from_secs_per_km(300),
        };
        let text = written(blocks.clone(), own);
        // 13 km/h of 12 km/h, whichever race is run at 5:00 /km.
        assert!(text.contains("1.083333"), "{text}");
        assert!(text.contains(&format!("pace=\"{index}\"")), "{text}");
        let read = parse(&text).expect("read");
        assert_eq!(read.blocks(own), Ok(blocks.clone()));
        // A runner who set another race gets the speed derived from it.
        let other = Race::ALL[(index + 2) % 5];
        let derived = RacePace {
            race: other,
            pace: own.estimate(other),
        };
        let steps = read.blocks(derived).expect("steps");
        let speed = asked(steps[0].steps().first().expect("a step")).expect("a speed");
        assert!(
            (1290..=1310).contains(&speed.centi_kmh()),
            "{race:?} {speed:?}"
        );
    }
}

#[test]
fn a_race_pace_suggests_the_others_and_keeps_the_bounds() {
    let from = |secs, race| ten_km(secs).estimate(race).secs_per_km();
    assert_eq!(from(300, Race::TenKm), 300);
    assert_eq!(from(300, Race::Mile), 269);
    assert_eq!(from(300, Race::FiveKm), 288);
    assert_eq!(from(300, Race::Half), 314);
    assert_eq!(from(300, Race::Marathon), 327);
    assert_eq!(from(150, Race::Mile), 150);
    assert_eq!(from(900, Race::Marathon), 900);
}

#[test]
fn a_race_index_out_of_range_is_the_ten_km() {
    assert_eq!(Race::at(0), Race::Mile);
    assert_eq!(Race::at(4), Race::Marathon);
    assert_eq!(Race::at(5), Race::TenKm);
    assert_eq!(Race::at(-1), Race::TenKm);
}

#[test]
fn a_route_is_written_as_its_slopes_and_without_a_speed_as_a_free_ride() {
    let read_back = |blocks: Vec<Block>| {
        parse(&written(blocks, FIVE))
            .expect("read")
            .blocks(FIVE)
            .expect("steps")
    };
    let route = crate::test_route::on_hill();
    assert_eq!(read_back(route.blocks.clone()).len(), 1);
    assert_eq!(changes(&route).len(), 1);
    // It keeps the speed of the warm-up.
    let mut warm = route;
    warm.blocks
        .insert(0, step(StepKind::Warmup, metres(500), kmh(900)));
    let inclines = deck(&read_back(warm.blocks.clone()));
    assert!(inclines.len() > 2, "{inclines:?}");
    assert!(inclines.contains(&Some(40)) && inclines.contains(&Some(-20)));
    assert_ne!(changes(&warm), changes(&crate::test_route::on_hill()));
}
