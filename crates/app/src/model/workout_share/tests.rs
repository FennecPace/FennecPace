#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::time::Duration;

use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target, WorkoutId};

use super::*;

fn blocks(centi_kmh: u16) -> Vec<Block> {
    vec![Block::Step(Step::new(
        StepKind::Work,
        StepEnd::Time(Duration::from_secs(60)),
        Target::Speed(Speed::from_centi_kmh(centi_kmh)),
    ))]
}

fn saved(names: &[&str]) -> Vec<Workout> {
    names
        .iter()
        .zip(0x100_u128..)
        .map(|(name, id)| Workout {
            id: WorkoutId::from_u128(id),
            name: (*name).to_owned(),
            blocks: blocks(1000),
        })
        .collect()
}

fn taken_by<'a>(names: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
    move |n: &str| names.iter().any(|t| name_key(t) == name_key(n))
}

fn file(names: &[&str]) -> WorkoutFile {
    WorkoutFile {
        workouts: names
            .iter()
            .map(|n| Incoming {
                name: (*n).to_owned(),
                blocks: Ok(blocks(950)),
                paced: None,
            })
            .collect(),
    }
}

fn ctx(saved: &[Workout]) -> Context<'_> {
    Context {
        saved,
        caps: UserCaps::new(Speed::from_centi_kmh(1200), Incline::from_deci_percent(100)),
        machine: MachineRange::default(),
        units: Units::Metric,
    }
}

/// A share with the review of `file` open against `saved`.
fn review(file: WorkoutFile, saved: &[Workout]) -> WorkoutShare {
    let mut share = WorkoutShare::default();
    share.finding();
    assert_eq!(
        share.answer(
            FileAnswer::Read(Ok(("coach.fpworkouts".to_owned(), file))),
            saved,
            &crate::model::pace_zones::PaceZones::default(),
        ),
        None
    );
    assert!(share.reviewing());
    share
}

fn names(view: &WorkoutShareView) -> Vec<&str> {
    view.rows.iter().map(|r| r.name.as_str()).collect()
}

#[test]
fn names_are_equal_trimmed_and_ignoring_case() {
    assert_eq!(name_key("  Hills "), name_key("hILLS"));
    assert_ne!(name_key("Hills"), name_key("Hill s"));
}

#[test]
fn a_free_name_stays() {
    assert_eq!(free_name(" Hills ", &taken_by(&["Tempo"])), "Hills");
}

#[test]
fn a_taken_name_gets_the_next_free_number() {
    assert_eq!(free_name("Hills", &taken_by(&["Hills"])), "Hills #2");
    assert_eq!(
        free_name("hills", &taken_by(&["Hills", "HILLS #2"])),
        "hills #3"
    );
}

#[test]
fn a_numbered_name_counts_on_and_never_stacks() {
    assert_eq!(free_name("Hills #2", &taken_by(&["Hills #2"])), "Hills #3");
    assert_eq!(
        free_name("Hills #7", &taken_by(&["Hills #7", "Hills #8"])),
        "Hills #9"
    );
    // Not a number: the whole name is the base.
    assert_eq!(free_name("Set #A", &taken_by(&["Set #A"])), "Set #A #2");
}

#[test]
fn the_suffix_shortens_the_base_never_itself() {
    let long = "x".repeat(MAX_NAME_CHARS);
    let proposed = free_name(&long, &taken_by(&[long.as_str()]));
    assert_eq!(proposed.chars().count(), MAX_NAME_CHARS);
    assert_eq!(proposed, format!("{} #2", "x".repeat(MAX_NAME_CHARS - 3)));
}

#[test]
fn proposals_see_the_saved_workouts_and_the_rows_above() {
    let saved = saved(&["Hills"]);
    let share = review(file(&["Hills", "Tempo", "tempo", "Hills"]), &saved);
    let view = share.view(true, &[], &ctx(&saved));
    assert_eq!(names(&view), ["Hills #2", "Tempo", "tempo #2", "Hills #3"]);
    assert_eq!(view.rows[0].name_note, "Name was taken: “Hills”");
    assert!(!view.rows[0].name_error);
    assert_eq!(view.rows[1].name_note, "");
    assert!(view.can_confirm);
    assert_eq!(view.confirm_text, "Import 4 workouts");
}

#[test]
fn a_typed_name_that_is_taken_or_empty_blocks_the_import() {
    let saved = saved(&["Hills"]);
    let mut share = review(file(&["A", "B"]), &saved);
    share.rename(0, " hills".to_owned());
    let view = share.view(true, &[], &ctx(&saved));
    assert_eq!(view.rows[0].name_note, NAME_TAKEN);
    assert!(view.rows[0].name_error && !view.can_confirm);
    share.rename(0, "B".to_owned());
    let view = share.view(true, &[], &ctx(&saved));
    assert_eq!(view.rows[1].name_note, NAME_TWICE, "the later row says it");
    assert!(!view.can_confirm);
    // Unticked, the other row no longer counts.
    share.set_ticked(1, false);
    assert!(share.can_confirm(&saved));
    share.rename(0, "   ".to_owned());
    let view = share.view(true, &[], &ctx(&saved));
    assert_eq!(view.rows[0].name_note, NAME_REQUIRED);
    assert!(!view.can_confirm);
    share.rename(0, "y".repeat(MAX_NAME_CHARS + 1));
    assert!(!share.can_confirm(&saved));
    share.rename(0, " Mine ".to_owned());
    assert_eq!(
        share.confirm(&saved),
        Some(vec![("Mine".to_owned(), blocks(950))])
    );
}

#[test]
fn unticked_workouts_are_not_imported() {
    let mut share = review(file(&["A", "B", "C"]), &[]);
    share.set_ticked(1, false);
    let added = share.confirm(&[]).expect("confirmed");
    assert!(added.iter().all(|(_, b)| *b == blocks(950)));
    let names: Vec<_> = added.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["A", "C"]);
    assert!(share.idle());
    let mut none = review(file(&["A"]), &[]);
    none.set_ticked(0, false);
    assert!(!none.can_confirm(&[]));
    assert_eq!(none.confirm(&[]), None);
}

#[test]
fn a_workout_already_there_is_offered_unticked() {
    let saved = saved(&["Hills"]);
    let same = |name: &str| Incoming {
        name: name.to_owned(),
        blocks: Ok(blocks(1000)),
        paced: None,
    };
    let share = review(
        WorkoutFile {
            workouts: vec![same("HILLS"), same("Hills")],
        },
        &saved,
    );
    let view = share.view(true, &[], &ctx(&saved));
    for row in &view.rows {
        assert!(!row.ticked);
        assert_eq!(row.note, ALREADY);
    }
    // Same name, other steps: no note, ticked.
    let other = WorkoutFile {
        workouts: vec![Incoming {
            name: "Hills".to_owned(),
            blocks: Ok(blocks(900)),
            paced: None,
        }],
    };
    let view = review(other, &saved).view(true, &[], &ctx(&saved));
    assert!(view.rows[0].ticked);
    assert_eq!(view.rows[0].note, "");
}

#[test]
fn a_workout_above_the_limits_is_noted_and_not_changed() {
    let fast = WorkoutFile {
        workouts: vec![Incoming {
            name: "Fast".to_owned(),
            blocks: Ok(blocks(2400)),
            paced: None,
        }],
    };
    let mut share = review(fast.clone(), &[]);
    let view = share.view(true, &[], &ctx(&[]));
    assert_eq!(
        view.rows[0].note,
        "Goes up to 24.0 km/h. Your limit is 12.0 km/h: the belt stops rising there."
    );
    assert!(view.rows[0].ticked && view.can_confirm, "information only");
    // The machine's maximum when it is the lower one.
    // A machine below the workout, the user's limit above it: the machine's maximum is named.
    let mut with_machine = ctx(&[]);
    with_machine.caps = UserCaps::new(Speed::from_centi_kmh(2500), Incline::from_deci_percent(100));
    with_machine.machine.speed_max = Some(1000);
    with_machine.units = Units::Imperial;
    let view = share.view(true, &[], &with_machine);
    assert_eq!(
        view.rows[0].note,
        "Goes up to 14.9 mph. Your treadmill goes up to 6.2 mph: the belt stops rising there."
    );
    // Stored as written.
    assert_eq!(
        share.confirm(&[]),
        Some(vec![("Fast".to_owned(), blocks(2400))])
    );
    // Within both: no note.
    let mut slow = review(fast, &[]);
    let mut roomy = ctx(&[]);
    roomy.caps = UserCaps::new(Speed::from_centi_kmh(2500), Incline::from_deci_percent(100));
    assert_eq!(slow.view(true, &[], &roomy).rows[0].note, "");
    slow.cancel();
}

#[test]
fn the_note_names_the_lower_of_the_two_limits() {
    let fast = WorkoutFile {
        workouts: vec![Incoming {
            name: "Fast".to_owned(),
            blocks: Ok(blocks(2400)),
            paced: None,
        }],
    };
    // Above the user's limit of 12 km/h and above the machine's maximum of 10 km/h: the belt
    // stops at the machine's.
    let mut both = ctx(&[]);
    both.machine.speed_max = Some(1000);
    let view = review(fast, &[]).view(true, &[], &both);
    assert_eq!(
        view.rows[0].note,
        "Goes up to 24.0 km/h. Your treadmill goes up to 10.0 km/h: the belt stops rising there."
    );
}

#[test]
fn a_workout_that_fails_the_checks_is_listed_and_cannot_be_ticked() {
    let content = WorkoutFile {
        workouts: vec![
            Incoming {
                name: "Bad".to_owned(),
                blocks: Err("it has no steps".to_owned()),
                paced: None,
            },
            Incoming {
                name: "Good".to_owned(),
                blocks: Ok(blocks(1000)),
                paced: None,
            },
        ],
    };
    let mut share = review(content, &[]);
    share.set_ticked(0, true);
    let view = share.view(true, &[], &ctx(&[]));
    assert!(!view.rows[0].importable && !view.rows[0].ticked);
    assert_eq!(view.rows[0].note, "Cannot be imported: it has no steps.");
    assert!(view.rows[0].note_warning);
    assert_eq!(view.confirm_text, "Import 1 workout");
}

#[test]
fn the_selection_ticks_by_key() {
    let mut share = WorkoutShare::default();
    share.start_selecting();
    share.toggle("a");
    share.toggle("c");
    share.toggle("a");
    let entries = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
    let view = share.view(true, &entries, &ctx(&[]));
    assert_eq!(view.ticked, [false, false, true]);
    assert_eq!(view.export_label, "Export 1");
    share.cancel();
    assert!(share.idle());
}

fn paced_file() -> WorkoutFile {
    let mut file = file(&["Morning run", "Plan"]);
    file.workouts[0].paced = Some(Box::new(crate::workout_file::Paced {
        average: Pace::from_secs_per_km(327),
        at_average: blocks(1100),
        by_piece: [blocks(1000), blocks(1200)].concat(),
        piece_km: 1,
    }));
    file
}

#[test]
fn a_recorded_run_is_imported_at_the_pace_chosen() {
    let zones = PaceZones::default();
    let mut share = review(paced_file(), &[]);
    let view = share.view(true, &[], &ctx(&[]));
    assert_eq!(view.route_paces, ["Your speed", "Average", "Per km"]);
    assert_eq!((view.route_pace, view.rows[0].peak_speed), (0, 950));
    assert_eq!(
        view.rows[0].note,
        "Recorded at 5:27 /km on average, without pauses."
    );
    assert_eq!(view.rows[1].note, NO_TIMES);

    share.rename(0, "Again".to_owned());
    share.set_ticked(1, false);
    share.set_route_pace(RoutePace::at(1), &[], &zones);
    let view = share.view(true, &[], &ctx(&[]));
    assert_eq!((view.route_pace, view.rows[0].peak_speed), (1, 1100));
    assert_eq!(view.rows[1].peak_speed, 950, "it has no pace");

    share.set_route_pace(RoutePace::at(2), &[], &zones);
    let view = share.view(true, &[], &ctx(&[]));
    assert_eq!((view.route_pace, view.rows[0].duration_s), (2, 120));
    assert_eq!(names(&view), ["Again", "Plan"]);
    assert_eq!((view.rows[0].ticked, view.rows[1].ticked), (true, false));
    let added = share.confirm(&[]).expect("imported");
    assert_eq!(
        added,
        [("Again".to_owned(), [blocks(1000), blocks(1200)].concat())]
    );
}

#[test]
fn the_pace_chosen_decides_whether_the_workout_is_there_already() {
    let zones = PaceZones::default();
    // The same name and steps as the run at its average pace.
    let mut mine = saved(&["Morning run"]);
    mine[0].blocks = blocks(1100);
    let mut share = review(paced_file(), &mine);
    let ticked = |share: &WorkoutShare| {
        let row = share.view(true, &[], &ctx(&mine)).rows.remove(0);
        (row.ticked, row.note.contains(ALREADY))
    };
    assert_eq!(ticked(&share), (true, false));
    share.set_route_pace(RoutePace::Average, &mine, &zones);
    assert_eq!(ticked(&share), (false, true));
    share.set_route_pace(RoutePace::Own, &mine, &zones);
    assert_eq!(ticked(&share), (true, false));
}

#[test]
fn a_file_without_recorded_runs_offers_no_pace() {
    let mut share = review(file(&["Hills"]), &[]);
    share.set_route_pace(RoutePace::Average, &[], &PaceZones::default());
    let view = share.view(true, &[], &ctx(&[]));
    assert!(view.route_paces.is_empty());
    assert_eq!(view.rows[0].note, "");
}
