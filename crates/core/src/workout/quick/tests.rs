use super::*;

fn parse(s: &str) -> std::result::Result<Vec<Block>, ParseError> {
    s.parse::<QuickEntry>().map(|q| q.blocks)
}

fn err(s: &str) -> Option<(usize, ParseErrorKind)> {
    parse(s).err().map(|e| (e.position, e.kind))
}

fn print(blocks: Vec<Block>) -> String {
    QuickEntry { blocks }.to_string()
}

fn canonical(s: &str) -> Option<String> {
    parse(s).ok().map(print)
}

fn first_step(s: &str) -> Option<Step> {
    match parse(s).ok()?.into_iter().next()? {
        Block::Step(step) => Some(step),
        Block::Repeat(_) | Block::Outer(_) => None,
    }
}

#[test]
fn reference_workout_round_trips() {
    let text = "15:00@7:30 + 10x(0:40@5:30 + 3:00@9:00) + 10:00@7:30";
    let blocks = parse(text);
    let expected =
        crate::workout::templates::reference(crate::workout::model::WorkoutId::from_u128(0)).blocks;
    assert_eq!(blocks, Ok(expected));
    assert_eq!(canonical(text).as_deref(), Some(text));
}

#[test]
fn distance_repeats_round_trip() {
    let text = "5x(1km@4:10 + 800m@5:30)";
    assert_eq!(canonical(text).as_deref(), Some(text));
    let blocks = parse(text).unwrap_or_default();
    let Some(Block::Repeat(r)) = blocks.first() else {
        return assert!(matches!(blocks.first(), Some(Block::Repeat(_))));
    };
    assert_eq!(r.count.get(), 5);
    let kinds: Vec<_> = r.steps.iter().map(|s| s.kind).collect();
    assert_eq!(kinds, vec![StepKind::Work, StepKind::Recover]);
    assert_eq!(
        r.steps.first().map(|s| s.end),
        Some(StepEnd::Distance(Distance::from_metres(1000)))
    );
}

#[test]
fn whitespace_and_case_are_tolerated() {
    assert_eq!(
        canonical("  15:00 @ 5:30+10 X ( 0:40@ 3:35 +3:00 @6:35 )+ 10:00@5:30 ").as_deref(),
        Some("15:00@5:30 + 10x(0:40@3:35 + 3:00@6:35) + 10:00@5:30")
    );
    assert_eq!(canonical("OPEN@KEEP").as_deref(), Some("open@keep"));
    assert_eq!(
        canonical("1 KM @ 12.5 KM/H").as_deref(),
        Some("1km@12.5kmh")
    );
}

#[test]
fn speed_incline_open_keep_and_named_round_trip() {
    let text = "5:00@8kmh,1% + 4:00@10.55kmh,-2.5% + open@keep + 1:00:00@#0000000000000000000000000000002a";
    assert_eq!(canonical(text).as_deref(), Some(text));
    let named = first_step("1:00@#2a").map(|s| s.target);
    assert_eq!(named, Some(Target::Named(PaceId::from_u128(42))));
}

#[test]
fn every_step_and_target_form_parses_to_the_model() {
    let step = first_step("1:02:03@12.34kmh,0.5%");
    assert_eq!(
        step.map(|s| (s.end, s.target, s.incline)),
        Some((
            StepEnd::Time(Duration::from_secs(3723)),
            Target::Speed(Speed::from_centi_kmh(1234)),
            Some(Incline::from_deci_percent(5)),
        ))
    );
    let step = first_step("1.5km@4:30");
    assert_eq!(
        step.map(|s| (s.end, s.target)),
        Some((
            StepEnd::Distance(Distance::from_metres(1500)),
            Target::Pace(Pace::from_secs_per_km(270)),
        ))
    );
}

#[test]
fn canonical_form_prints_whole_km_and_hours() {
    assert_eq!(
        canonical("1500m@5:00 + 2000m@5:00").as_deref(),
        Some("1500m@5:00 + 2km@5:00")
    );
    assert_eq!(canonical("90:00@6:00").as_deref(), Some("1:30:00@6:00"));
}

#[test]
fn kinds_are_inferred() {
    use StepKind::{Cooldown, Recover, Warmup, Work};
    let kinds = |s: &str| -> Vec<StepKind> {
        parse(s)
            .unwrap_or_default()
            .iter()
            .flat_map(Block::steps)
            .map(|s| s.kind)
            .collect()
    };
    assert_eq!(kinds("1:00@5:00"), vec![Work]);
    assert_eq!(
        kinds("1:00@5:00 + 1:00@5:00 + 1:00@5:00"),
        vec![Warmup, Work, Cooldown]
    );
    assert_eq!(kinds("3x(1:00@5:00)"), vec![Work]);
    assert_eq!(
        kinds("3x(1:00@5:00 + 1:00@5:00 + 1:00@6:00)"),
        vec![Work, Work, Recover]
    );
}

#[test]
fn repeat_count_one_and_max_are_accepted() {
    assert_eq!(canonical("1x(1:00@5:00)").as_deref(), Some("1x(1:00@5:00)"));
    assert_eq!(
        canonical("65535x(1:00@5:00)").as_deref(),
        Some("65535x(1:00@5:00)")
    );
}

#[test]
fn repeat_count_one_past_max_is_too_large() {
    assert_eq!(
        err("65536x(1:00@5:00)"),
        Some((0, ParseErrorKind::TooLarge))
    );
}

#[test]
fn repeat_count_zero_is_refused() {
    assert_eq!(
        err("1:00@5:00 + 0x(1:00@5:00)"),
        Some((12, ParseErrorKind::ZeroCount))
    );
}

#[test]
fn empty_input_is_refused() {
    assert_eq!(err(""), Some((0, ParseErrorKind::Empty)));
    assert_eq!(err("   "), Some((3, ParseErrorKind::Empty)));
}

#[test]
fn empty_repeat_is_refused() {
    assert_eq!(err("3x( )"), Some((3, ParseErrorKind::EmptyRepeat)));
}

#[test]
fn a_group_in_a_group_is_an_outer_group() {
    let text = "10:00@5:35 + 3x(4x(0:40@3:45 + 3:00@6:45) + 5:00@6:45) + 10:00@5:35";
    let entry = QuickEntry {
        blocks: parse(text).unwrap_or_default(),
    };
    assert_eq!(entry.to_string(), text);
    assert_eq!(entry.blocks.len(), 3);
    let outer = match entry.blocks.get(1) {
        Some(Block::Outer(outer)) => Some(outer),
        _ => None,
    };
    assert_eq!(
        outer.map(|o| (o.count.get(), o.skip_last_recovery)),
        Some((3, true))
    );
    assert!(matches!(
        outer.map(|o| o.blocks.as_slice()),
        Some([Block::Repeat(inner), Block::Step(rest)])
            if inner.count.get() == 4
                && inner.skip_last_recovery
                && inner.steps.len() == 2
                && inner.steps[1].kind == StepKind::Recover
                // The single step that closes each round is a recovery.
                && rest.kind == StepKind::Recover
    ));
}

#[test]
fn a_group_holding_one_group_round_trips() {
    let entry = QuickEntry {
        blocks: parse("2x(3x(1:00@5:00))").unwrap_or_default(),
    };
    assert_eq!(entry.to_string(), "2x(3x(1:00@5:00))");
    assert!(matches!(
        entry.blocks.as_slice(),
        [Block::Outer(outer)] if matches!(outer.blocks.as_slice(), [Block::Repeat(_)])
    ));
}

#[test]
fn single_steps_of_an_outer_group_are_work_but_a_closing_one() {
    let entry = QuickEntry {
        blocks: parse("2x(1:00@5:00 + 3x(1:00@4:00) + 2:00@6:00)").unwrap_or_default(),
    };
    assert!(matches!(
        entry.blocks.as_slice(),
        [Block::Outer(outer)] if matches!(
            outer.blocks.as_slice(),
            [Block::Step(first), Block::Repeat(_), Block::Step(last)]
                if first.kind == StepKind::Work && last.kind == StepKind::Recover
        )
    ));
    // A group that ends with a group has no closing step to mark.
    let entry = QuickEntry {
        blocks: parse("2x(1:00@5:00 + 3x(1:00@4:00))").unwrap_or_default(),
    };
    assert!(matches!(
        entry.blocks.as_slice(),
        [Block::Outer(outer)] if matches!(
            outer.blocks.as_slice(),
            [Block::Step(first), Block::Repeat(_)] if first.kind == StepKind::Work
        )
    ));
}

#[test]
fn groups_nest_two_levels_and_not_three() {
    assert!("1x(2x(1:00@5:00))".parse::<QuickEntry>().is_ok());
    assert_eq!(
        err("1x(1x(2x(1:00@5:00)))"),
        Some((6, ParseErrorKind::TooDeep))
    );
    assert_eq!(
        "1x(1x(2x(1:00@5:00)))"
            .parse::<QuickEntry>()
            .err()
            .map(|e| e.to_string())
            .as_deref(),
        Some("repeat groups nest 2 levels only, at position 6")
    );
}

#[test]
fn a_bare_bracket_in_a_group_is_not_a_step() {
    assert_eq!(
        err("2x((1:00@5:00))"),
        Some((3, ParseErrorKind::Expected(Expected::Step)))
    );
}

#[test]
fn missing_close_paren_is_reported_at_the_end() {
    assert_eq!(
        err("2x(1:00@5:00"),
        Some((12, ParseErrorKind::Expected(Expected::PlusOrClose)))
    );
}

#[test]
fn missing_open_paren_is_reported() {
    assert_eq!(
        err("2x 1:00@5:00"),
        Some((3, ParseErrorKind::Expected(Expected::Open)))
    );
}

#[test]
fn missing_at_is_reported() {
    assert_eq!(
        err("1:00 5:00"),
        Some((5, ParseErrorKind::Expected(Expected::At)))
    );
}

#[test]
fn missing_target_is_reported() {
    assert_eq!(
        err("1:00@"),
        Some((5, ParseErrorKind::Expected(Expected::Target)))
    );
}

#[test]
fn trailing_plus_is_reported() {
    assert_eq!(
        err("1:00@5:00 +"),
        Some((11, ParseErrorKind::Expected(Expected::Item)))
    );
}

#[test]
fn junk_after_a_step_is_reported() {
    assert_eq!(
        err("1:00@5:00 x"),
        Some((10, ParseErrorKind::Expected(Expected::PlusOrEnd)))
    );
}

#[test]
fn item_must_start_like_a_step() {
    assert_eq!(
        err("@5:00"),
        Some((0, ParseErrorKind::Expected(Expected::Item)))
    );
}

#[test]
fn distance_without_unit_is_reported() {
    assert_eq!(
        err("800@5:00"),
        Some((3, ParseErrorKind::Expected(Expected::Unit)))
    );
}

#[test]
fn speed_without_unit_is_reported() {
    assert_eq!(
        err("1:00@12.5"),
        Some((9, ParseErrorKind::Expected(Expected::Unit)))
    );
}

#[test]
fn incline_needs_a_number_and_percent() {
    assert_eq!(
        err("1:00@5:00,"),
        Some((10, ParseErrorKind::Expected(Expected::Incline)))
    );
    assert_eq!(
        err("1:00@5:00,2"),
        Some((11, ParseErrorKind::Expected(Expected::Unit)))
    );
}

#[test]
fn seconds_must_have_two_digits() {
    assert_eq!(
        err("1:0@5:00"),
        Some((3, ParseErrorKind::Expected(Expected::Digit)))
    );
    assert_eq!(
        err("1:@5:00"),
        Some((2, ParseErrorKind::Expected(Expected::Digit)))
    );
}

#[test]
fn seconds_of_60_are_out_of_range() {
    assert_eq!(err("1:59@5:00"), None);
    assert_eq!(err("1:60@5:00"), Some((2, ParseErrorKind::FieldOutOfRange)));
    assert_eq!(err("1:00@4:60"), Some((7, ParseErrorKind::FieldOutOfRange)));
}

#[test]
fn zero_time_is_refused() {
    assert_eq!(err("0:00@5:00"), Some((0, ParseErrorKind::ZeroLength)));
}

#[test]
fn shortest_time_and_distance_are_accepted() {
    assert_eq!(
        canonical("0:01@5:00 + 1m@5:00").as_deref(),
        Some("0:01@5:00 + 1m@5:00")
    );
}

#[test]
fn zero_distance_is_refused() {
    assert_eq!(err("0m@5:00"), Some((0, ParseErrorKind::ZeroLength)));
    assert_eq!(err("0.000km@5:00"), Some((0, ParseErrorKind::ZeroLength)));
}

#[test]
fn zero_pace_is_refused() {
    assert_eq!(err("1:00@0:00"), Some((5, ParseErrorKind::ZeroPace)));
}

#[test]
fn zero_speed_is_allowed() {
    assert_eq!(canonical("1:00@0kmh").as_deref(), Some("1:00@0kmh"));
}

#[test]
fn pace_max_is_accepted_and_one_past_is_too_large() {
    // u16::MAX s = 1092:15.
    assert_eq!(canonical("1:00@1092:15").as_deref(), Some("1:00@1092:15"));
    assert_eq!(err("1:00@1092:16"), Some((5, ParseErrorKind::TooLarge)));
}

#[test]
fn speed_max_is_accepted_and_one_past_is_too_large() {
    assert_eq!(
        canonical("1:00@655.35kmh").as_deref(),
        Some("1:00@655.35kmh")
    );
    assert_eq!(err("1:00@655.36kmh"), Some((5, ParseErrorKind::TooLarge)));
}

#[test]
fn distance_max_is_accepted_and_one_past_is_too_large() {
    assert_eq!(
        canonical("4294967295m@5:00").as_deref(),
        Some("4294967295m@5:00")
    );
    assert_eq!(err("4294967296m@5:00"), Some((0, ParseErrorKind::TooLarge)));
}

#[test]
fn incline_limits() {
    assert_eq!(
        canonical("1:00@keep,-3276.8%").as_deref(),
        Some("1:00@keep,-3276.8%")
    );
    assert_eq!(
        err("1:00@keep,3276.8%"),
        Some((10, ParseErrorKind::TooLarge))
    );
}

#[test]
fn huge_number_overflow_is_too_large() {
    assert_eq!(
        err("99999999999999999999:00@5:00"),
        Some((0, ParseErrorKind::TooLarge))
    );
}

#[test]
fn too_many_decimals_are_refused() {
    assert_eq!(
        err("1.0001km@5:00"),
        Some((2, ParseErrorKind::TooManyDecimals))
    );
    assert_eq!(err("1.5m@5:00"), Some((3, ParseErrorKind::TooManyDecimals)));
    assert_eq!(
        err("1:00@12.345kmh"),
        Some((8, ParseErrorKind::TooManyDecimals))
    );
}

#[test]
fn named_id_longer_than_32_digits_is_too_large() {
    let id = "1".repeat(33);
    assert_eq!(
        err(&format!("1:00@#{id}")),
        Some((6, ParseErrorKind::TooLarge))
    );
}

#[test]
fn non_ascii_input_reports_a_position_without_panicking() {
    assert_eq!(
        err("1:00@5:00 + ×"),
        Some((12, ParseErrorKind::Expected(Expected::Item)))
    );
}

#[test]
fn errors_display_with_position() {
    let e = "2x(0x(1:00@5:00))"
        .parse::<QuickEntry>()
        .err()
        .map(|e| e.to_string());
    assert_eq!(e.as_deref(), Some("repeat count of zero at position 3"));
}

#[test]
fn parsed_workouts_validate() {
    let blocks = parse("15:00@5:30 + 10x(0:40@3:35 + 3:00@6:35) + 10:00@5:30").unwrap_or_default();
    let w = crate::workout::model::Workout {
        id: crate::workout::model::WorkoutId::from_u128(1),
        name: String::new(),
        blocks,
    };
    assert_eq!(w.validate(), Ok(()));
}

#[test]
fn a_built_in_zone_is_written_and_read_by_its_key() {
    use crate::workout::zones::{ZoneId, ZoneKey, ZoneRef, default_range};
    let text = "10:00@easy + 5x(1km@threshold + 2:00@recovery) + 5:00@Easy";
    let blocks = parse(text).unwrap_or_default();
    let printed = QuickEntry {
        blocks: blocks.clone(),
    }
    .to_string();
    assert_eq!(
        printed,
        "10:00@easy + 5x(1km@threshold + 2:00@recovery) + 5:00@easy"
    );
    assert_eq!(parse(&printed).unwrap_or_default(), blocks);
    // Parsed without a zone table: the default table's speed, never zero.
    let first = match blocks.first() {
        Some(Block::Step(first)) => Some(first.target),
        _ => None,
    };
    assert_eq!(
        first,
        Some(Target::Zone {
            zone: ZoneRef::Builtin(ZoneKey::Easy),
            speed: default_range(ZoneKey::Easy).mid_speed(),
        })
    );
    for zone in ZoneKey::ALL {
        let parsed = parse(&format!("1:00@{}", zone.key())).unwrap_or_default();
        assert!(
            matches!(parsed.first(), Some(Block::Step(s)) if matches!(s.target, Target::Zone { zone: ZoneRef::Builtin(z), .. } if z == zone)),
            "{zone:?}"
        );
    }
    // A zone of the user's own prints as its speed.
    let custom = Step::new(
        StepKind::Work,
        StepEnd::Time(Duration::from_secs(60)),
        Target::Zone {
            zone: ZoneRef::Custom(ZoneId::from_u128(7)),
            speed: Speed::from_centi_kmh(1234),
        },
    );
    let printed = QuickEntry {
        blocks: vec![Block::Step(custom)],
    }
    .to_string();
    assert_eq!(printed, "1:00@12.34kmh");
    // An unknown word is still not a target.
    assert_eq!(
        err("1:00@marathon"),
        Some((5, ParseErrorKind::Expected(Expected::Target)))
    );
    // The message names every word that is one.
    let message = Expected::Target.to_string();
    for zone in ZoneKey::ALL {
        assert!(message.contains(zone.key()), "{message}");
    }
}

#[test]
fn a_pace_typed_with_a_point_is_read_as_minutes_and_seconds() {
    // A number pad has no colon. The pace prints back with one.
    assert_eq!(canonical("0:40@3.30").as_deref(), Some("0:40@3:30"));
    assert_eq!(
        canonical("15:00@5.30 + 10x(0:40@3.30 + 3:00@6.30) + 10:00@5.30").as_deref(),
        Some("15:00@5:30 + 10x(0:40@3:30 + 3:00@6:30) + 10:00@5:30")
    );
    assert_eq!(canonical("1km@4.05,1%").as_deref(), Some("1km@4:05,1%"));
    assert_eq!(canonical("1:00@12.00").as_deref(), Some("1:00@12:00"));
}

#[test]
fn a_number_with_a_point_and_a_speed_unit_stays_a_speed() {
    assert_eq!(canonical("1:00@5.30kmh").as_deref(), Some("1:00@5.3kmh"));
    assert_eq!(canonical("1:00@5.30 km/h").as_deref(), Some("1:00@5.3kmh"));
    assert_eq!(canonical("1:00@5.30 KMH").as_deref(), Some("1:00@5.3kmh"));
}

#[test]
fn a_pace_with_a_point_keeps_the_limits_of_one_with_a_colon() {
    // Seconds of 60 and up, and 0.00, are refused as with a colon.
    assert_eq!(err("1:00@3.60"), err("1:00@3:60"));
    assert_eq!(err("1:00@3.75"), Some((7, ParseErrorKind::FieldOutOfRange)));
    assert_eq!(err("1:00@0.00"), Some((5, ParseErrorKind::ZeroPace)));
    // One digit or three after the point is no pace: a speed without its unit, as before.
    assert_eq!(
        err("1:00@3.5"),
        Some((8, ParseErrorKind::Expected(Expected::Unit)))
    );
    assert_eq!(
        err("1:00@3.305"),
        Some((7, ParseErrorKind::TooManyDecimals))
    );
}

#[test]
fn a_time_typed_with_a_point_is_read_as_minutes_and_seconds() {
    assert_eq!(canonical("6.30@5:00").as_deref(), Some("6:30@5:00"));
    assert_eq!(canonical("0.40@3.30").as_deref(), Some("0:40@3:30"));
    assert_eq!(canonical("1.02.03@keep").as_deref(), Some("1:02:03@keep"));
    assert_eq!(canonical("1:02.03@keep").as_deref(), Some("1:02:03@keep"));
    // With a unit the number stays a distance.
    assert_eq!(canonical("1.25km@keep").as_deref(), Some("1250m@keep"));
    assert_eq!(canonical("1.00 km@keep").as_deref(), Some("1km@keep"));
}

#[test]
fn a_time_with_a_point_keeps_the_limits_of_one_with_a_colon() {
    assert_eq!(err("6.60@keep"), err("6:60@keep"));
    assert_eq!(err("0.00@keep"), err("0:00@keep"));
    // One digit after the point is no time: a distance without its unit, as before.
    assert_eq!(
        err("6.5@keep"),
        Some((3, ParseErrorKind::Expected(Expected::Unit)))
    );
}

#[test]
fn a_step_without_a_target_is_the_word_none() {
    let text = "3x(0:15@2:55 + 3:00@none,0% + 5:00@4:45)";
    let blocks = parse(text).unwrap_or_default();
    assert_eq!(QuickEntry { blocks }.to_string(), text);
    assert_eq!(
        parse("open@NONE").unwrap_or_default(),
        vec![Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Open,
            Target::NoTarget {
                speed: DEFAULT_WALKING_SPEED
            }
        ))]
    );
}
