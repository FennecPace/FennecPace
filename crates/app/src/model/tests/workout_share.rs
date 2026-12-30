//! Workout files in the library, end to end through the model: export, import, the flag, and an
//! imported workout above the machine's maximum on the simulator.

use std::time::Duration;

use fennecpace_core::units::Speed;
use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target, Workout, WorkoutId};
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::SimConfig;

use super::{Rig, last_toast, secs};
use crate::model::types::SettingKey;
use crate::model::view::{RunMode, ToastTone};
use crate::model::workout_share::zwo::PaceEdit;
use crate::model::workout_share::{FileAnswer, ShareIntent};
use crate::model::{App, Command, Input, Settings, UiIntent};
use crate::workout_file::{self, Incoming, WorkoutFile};
use crate::zwo;
use crate::zwo::Race;

fn timed(minutes: u64, centi_kmh: u16) -> Block {
    Block::Step(Step::new(
        StepKind::Work,
        StepEnd::Time(Duration::from_secs(minutes * 60)),
        Target::Speed(Speed::from_centi_kmh(centi_kmh)),
    ))
}

fn mine() -> Vec<Workout> {
    vec![
        Workout {
            id: WorkoutId::from_u128(0x100),
            name: "Hills".to_owned(),
            blocks: vec![timed(5, 900)],
        },
        Workout {
            id: WorkoutId::from_u128(0x101),
            name: "Tempo".to_owned(),
            blocks: vec![timed(20, 1100)],
        },
    ]
}

fn with_workouts(mut rig: Rig, list: Vec<Workout>) -> Rig {
    let app = std::mem::replace(&mut rig.app, App::new(Settings::default(), None));
    rig.app = app.with_workouts(list);
    rig
}

fn share(rig: &mut Rig, intent: ShareIntent) {
    rig.ui(UiIntent::WorkoutShare(intent));
}

/// Picks a file holding `workouts` (name, blocks) through "Import workouts".
fn import(rig: &mut Rig, workouts: Vec<(&str, Vec<Block>)>) {
    rig.workout_pick = Some(FileAnswer::Read(Ok((
        "coach.fpworkouts".to_owned(),
        WorkoutFile {
            workouts: workouts
                .into_iter()
                .map(|(name, blocks)| Incoming {
                    name: name.to_owned(),
                    blocks: Ok(blocks),
                    paced: None,
                })
                .collect(),
        },
    ))));
    share(rig, ShareIntent::Import);
}

#[test]
fn on_in_a_fresh_install_and_hidden_when_switched_off() {
    let mut rig = Rig::new(SimConfig::full_control());
    assert!(rig.view().share.enabled);
    rig.ui(UiIntent::SetFeature("workout-sharing".to_owned(), false));
    assert!(!rig.view().share.enabled);
    let before = rig.commands.len();
    share(&mut rig, ShareIntent::Import);
    share(&mut rig, ShareIntent::StartSelecting);
    share(&mut rig, ShareIntent::ExportOne(0));
    assert_eq!(
        rig.commands.len(),
        before,
        "no entry works with the flag off"
    );
    assert!(!rig.view().share.selecting);
}

fn zwo_on(rig: Rig) -> Rig {
    let mut rig = with_workouts(rig, mine());
    rig.ui(UiIntent::SetOption(SettingKey::ZwoWorkouts, true));
    rig
}

/// Where "Hills" and "Tempo" stand in the list.
fn places(rig: &Rig) -> (i32, i32) {
    let list = rig.view().workouts.workouts;
    let at = |name: &str| {
        let i = list.iter().position(|w| w.name == name).expect(name);
        i32::try_from(i).expect("short list")
    };
    (at("Hills"), at("Tempo"))
}

/// Opens the export sheet of one workout and chooses the Zwift file.
fn export_to_zwift(rig: &mut Rig, row: i32) {
    share(rig, ShareIntent::ExportOne(row));
    share(rig, ShareIntent::SetZwo(true));
}

#[test]
fn without_the_zwift_setting_an_export_asks_nothing_and_a_zwo_file_still_opens() {
    let mut rig = with_workouts(Rig::new(SimConfig::full_control()), mine());
    rig.ui(UiIntent::SetOption(SettingKey::ZwoWorkouts, false));
    let (hills, _) = places(&rig);
    share(&mut rig, ShareIntent::ExportOne(hills));
    assert!(!rig.view().share.format_open);
    assert!(matches!(
        rig.commands.last(),
        Some(Command::ExportWorkouts(_))
    ));
    let file = zwo::parse(ZWO).expect("a workout");
    rig.workout_pick = Some(FileAnswer::Zwo("race.zwo".to_owned(), file));
    share(&mut rig, ShareIntent::Import);
    // The import sheet asks for the pace itself; the setting stays as it is.
    let view = rig.view().share;
    assert!(view.review_open && view.review_zwo);
    let before = rig.view().workouts.workouts.len();
    share(
        &mut rig,
        ShareIntent::ZwiftPace(PaceEdit::Typed("5:00".to_owned())),
    );
    share(&mut rig, ShareIntent::Confirm);
    assert_eq!(rig.view().workouts.workouts.len(), before + 1);
    assert!(!rig.app.settings().zwo_workouts);
    // The pace on the Settings page belongs to the setting.
    rig.ui(UiIntent::ZwoPace(PaceEdit::Typed("4:20".to_owned())));
    assert_eq!(rig.view().settings.zwo_pace, "5:00");
}

#[test]
fn the_export_sheet_starts_from_the_stored_pace_and_stores_the_changed_one() {
    let mut rig = zwo_on(Rig::new(SimConfig::full_control()));
    let (hills, _) = places(&rig);
    rig.ui(UiIntent::ZwoPace(PaceEdit::Typed("4:20".to_owned())));
    export_to_zwift(&mut rig, hills);
    let view = rig.view().share;
    assert!(view.format_open && view.format_zwo && view.format_can_export);
    assert_eq!(view.zwift_pace, "4:20");

    // Cancel stores nothing.
    share(&mut rig, ShareIntent::ZwiftPace(PaceEdit::Step(1)));
    assert_eq!(rig.view().share.zwift_pace, "4:25");
    share(&mut rig, ShareIntent::CancelFormat);
    assert!(!rig.view().share.format_open);
    assert_eq!(rig.view().settings.zwo_pace, "4:20");

    export_to_zwift(&mut rig, hills);
    share(&mut rig, ShareIntent::ZwiftPace(PaceEdit::Step(-2)));
    share(&mut rig, ShareIntent::ExportFormat);
    assert_eq!(rig.view().settings.zwo_pace, "4:10");
    let Some(Command::ExportZwo(workout, pace)) = rig.commands.last().cloned() else {
        panic!("exported: {:?}", rig.commands.last());
    };
    assert_eq!(
        (workout.name.as_str(), pace.pace.secs_per_km()),
        ("Hills", 250)
    );
    assert!(!rig.view().share.busy && !rig.view().share.format_open);
}

#[test]
fn the_export_sheet_stays_until_the_zwift_file_is_written() {
    let mut rig = zwo_on(Rig::new(SimConfig::full_control()));
    rig.hold_zwo = true;
    let (hills, _) = places(&rig);
    rig.ui(UiIntent::ZwoPace(PaceEdit::Typed("4:20".to_owned())));
    export_to_zwift(&mut rig, hills);
    share(&mut rig, ShareIntent::ExportFormat);
    let view = rig.view().share;
    assert!(view.busy && view.format_open);
    assert_eq!(view.zwift_pace, "4:20");
    // A second press while it is written exports nothing more.
    share(&mut rig, ShareIntent::ExportFormat);
    let exports = |c: &&Command| matches!(c, Command::ExportZwo(..));
    assert_eq!(rig.commands.iter().filter(exports).count(), 1);
    rig.input(Input::WorkoutFile(FileAnswer::Exported(Ok(
        "Saved".to_owned()
    ))));
    let view = rig.view().share;
    assert!(!view.busy && !view.format_open);
}

#[test]
fn each_race_keeps_its_pace_and_the_file_counts_in_the_chosen_one() {
    let mut rig = zwo_on(Rig::new(SimConfig::full_control()));
    let (hills, _) = places(&rig);
    rig.ui(UiIntent::ZwoPace(PaceEdit::Typed("5:00".to_owned())));

    // The Settings page shows no estimate; the first press takes it.
    rig.ui(UiIntent::ZwoPace(PaceEdit::Race(Race::Half)));
    assert_eq!(rig.view().settings.zwo_race, 3);
    assert_eq!(rig.view().settings.zwo_pace, "");
    rig.ui(UiIntent::ZwoPace(PaceEdit::Step(1)));
    assert_eq!(rig.view().settings.zwo_pace, "5:14");
    rig.ui(UiIntent::ZwoPace(PaceEdit::Race(Race::TenKm)));
    assert_eq!(rig.view().settings.zwo_pace, "5:00");

    // A sheet shows the estimate at once and stores it only with the export.
    let race = |race| ShareIntent::ZwiftPace(PaceEdit::Race(race));
    export_to_zwift(&mut rig, hills);
    share(&mut rig, race(Race::FiveKm));
    let view = rig.view().share;
    assert_eq!((view.zwift_race, view.zwift_pace.as_str()), (1, "4:48"));
    assert!(view.format_can_export && !view.zwift_pace_error);
    share(&mut rig, ShareIntent::CancelFormat);
    assert_eq!(rig.view().settings.zwo_race, 2);

    export_to_zwift(&mut rig, hills);
    share(&mut rig, race(Race::FiveKm));
    share(&mut rig, ShareIntent::ExportFormat);
    let settings = rig.view().settings;
    assert_eq!((settings.zwo_race, settings.zwo_pace.as_str()), (1, "4:48"));
    let Some(Command::ExportZwo(_, own)) = rig.commands.last() else {
        panic!("exported: {:?}", rig.commands.last());
    };
    assert_eq!((own.race, own.pace.secs_per_km()), (Race::FiveKm, 288));
}

#[test]
fn an_emptied_pace_is_not_filled_with_an_estimate_again() {
    let mut rig = zwo_on(Rig::new(SimConfig::full_control()));
    let (hills, _) = places(&rig);
    rig.ui(UiIntent::ZwoPace(PaceEdit::Typed("5:00".to_owned())));
    export_to_zwift(&mut rig, hills);
    share(&mut rig, ShareIntent::ZwiftPace(PaceEdit::Race(Race::Mile)));
    share(
        &mut rig,
        ShareIntent::ZwiftPace(PaceEdit::Typed(String::new())),
    );
    let view = rig.view().share;
    assert_eq!(view.zwift_pace, "");
    assert!(!view.format_can_export);
}

#[test]
fn without_a_pace_only_the_own_file_can_be_exported() {
    let mut rig = zwo_on(Rig::new(SimConfig::full_control()));
    let (hills, _) = places(&rig);
    export_to_zwift(&mut rig, hills);
    let view = rig.view().share;
    assert_eq!(view.zwift_pace, "");
    assert!(!view.format_can_export);
    let before = rig.commands.len();
    share(&mut rig, ShareIntent::ExportFormat);
    assert_eq!(rig.commands.len(), before);
    assert!(rig.view().share.format_open, "still asking");
    share(&mut rig, ShareIntent::SetZwo(false));
    assert!(rig.view().share.format_can_export);
    share(&mut rig, ShareIntent::ExportFormat);
    assert!(matches!(
        rig.commands.last(),
        Some(Command::ExportWorkouts(_))
    ));
}

#[test]
fn a_typed_pace_outside_the_range_is_refused_and_the_limits_are_taken() {
    let mut rig = zwo_on(Rig::new(SimConfig::full_control()));
    let (hills, _) = places(&rig);
    export_to_zwift(&mut rig, hills);
    let mut typed = |text: &str| {
        share(
            &mut rig,
            ShareIntent::ZwiftPace(PaceEdit::Typed(text.to_owned())),
        );
        let view = rig.view().share;
        (view.zwift_pace, view.zwift_pace_error)
    };
    assert_eq!(typed("2:30"), ("2:30".to_owned(), false));
    assert_eq!(typed("2:29"), ("2:30".to_owned(), true));
    assert_eq!(typed("15:00"), ("15:00".to_owned(), false));
    assert_eq!(typed("15:01"), ("15:00".to_owned(), true));
    assert_eq!(typed("fast"), ("15:00".to_owned(), true));
    assert_eq!(typed(""), (String::new(), true));
    // The buttons stop at the limits.
    share(&mut rig, ShareIntent::ZwiftPace(PaceEdit::Step(i32::MAX)));
    assert_eq!(
        rig.view().share.zwift_pace,
        "7:00",
        "the first press sets a pace"
    );
    share(&mut rig, ShareIntent::ZwiftPace(PaceEdit::Step(i32::MAX)));
    assert_eq!(rig.view().share.zwift_pace, "15:00");
    share(&mut rig, ShareIntent::ZwiftPace(PaceEdit::Step(i32::MIN)));
    assert_eq!(rig.view().share.zwift_pace, "2:30");
}

#[test]
fn several_workouts_go_into_the_own_file_and_cancel_returns_to_the_selection() {
    let mut rig = zwo_on(Rig::new(SimConfig::full_control()));
    let (hills, tempo) = places(&rig);
    share(&mut rig, ShareIntent::StartSelecting);
    share(&mut rig, ShareIntent::Toggle(hills));
    share(&mut rig, ShareIntent::Toggle(tempo));
    share(&mut rig, ShareIntent::ExportSelected);
    share(&mut rig, ShareIntent::SetZwo(true));
    let view = rig.view().share;
    assert!(view.format_open && !view.format_zwo && !view.format_can_zwo);
    share(&mut rig, ShareIntent::CancelFormat);
    let view = rig.view().share;
    assert!(view.selecting);
    assert_eq!(view.ticked.iter().filter(|t| **t).count(), 2);
    share(&mut rig, ShareIntent::ExportSelected);
    share(&mut rig, ShareIntent::ExportFormat);
    let Some(Command::ExportWorkouts(list)) = rig.commands.last() else {
        panic!("exported");
    };
    assert_eq!(list.len(), 2);
}

/// Ten minutes at the 10 km pace.
const ZWO: &str = "<workout_file><name>Race</name><sportType>run</sportType>\
    <durationType>time</durationType><workout>\
    <SteadyState Duration=\"600\" Power=\"1.0\" pace=\"2\"/></workout></workout_file>";

#[test]
fn the_speeds_of_a_zwo_file_follow_the_pace_of_the_import_sheet() {
    let mut rig = zwo_on(Rig::new(SimConfig::full_control()));
    let file = zwo::parse(ZWO).expect("a workout");
    rig.workout_pick = Some(FileAnswer::Zwo("race.zwo".to_owned(), file));
    share(&mut rig, ShareIntent::Import);
    let view = rig.view().share;
    assert!(view.review_open && view.review_zwo);
    assert!(!view.rows[0].importable && !view.can_confirm, "no pace yet");

    share(
        &mut rig,
        ShareIntent::ZwiftPace(PaceEdit::Typed("5:00".to_owned())),
    );
    let view = rig.view().share;
    assert!(view.rows[0].importable && view.rows[0].ticked && view.can_confirm);
    assert_eq!(view.rows[0].peak_speed, 1200);

    // A typed name and an unticked box survive a change of the pace.
    share(&mut rig, ShareIntent::Rename(0, "My race".to_owned()));
    share(&mut rig, ShareIntent::SetTicked(0, false));
    share(
        &mut rig,
        ShareIntent::ZwiftPace(PaceEdit::Typed("6:00".to_owned())),
    );
    let row = rig.view().share.rows[0].clone();
    assert_eq!((row.name.as_str(), row.peak_speed), ("My race", 1000));
    assert!(!row.ticked);

    share(&mut rig, ShareIntent::SetTicked(0, true));
    share(&mut rig, ShareIntent::Confirm);
    assert_eq!(rig.view().settings.zwo_pace, "6:00");
    let stored = rig.commands.iter().rev().find_map(|c| match c {
        Command::SaveWorkouts(list) => Some(list.clone()),
        _ => None,
    });
    assert_eq!(stored.expect("stored")[2].name, "My race");
}

#[test]
fn an_import_only_adds_and_leaves_every_workout_as_it_was() {
    let rig = Rig::new(SimConfig::full_control());
    let mut rig = with_workouts(rig, mine());
    let before = rig.app.view();
    import(
        &mut rig,
        vec![
            ("hills", vec![timed(3, 2400)]),
            ("Hills", vec![timed(4, 1000)]),
            ("Skip me", vec![timed(1, 800)]),
            ("Tempo", vec![timed(20, 1100)]),
        ],
    );
    let view = rig.view().share;
    assert!(view.review_open);
    let names: Vec<_> = view.rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["hills #2", "Hills #3", "Skip me", "Tempo #2"]);
    assert!(!view.rows[3].ticked, "already there");
    share(&mut rig, ShareIntent::SetTicked(2, false));
    share(&mut rig, ShareIntent::Rename(1, "Short hills".to_owned()));
    share(&mut rig, ShareIntent::Confirm);
    let Some(Command::SaveWorkouts(stored)) = rig.commands.last().cloned() else {
        panic!("stored");
    };
    // The two saved workouts are exactly as before, ids included; the two ticked ones follow.
    assert_eq!(stored[..2], mine()[..]);
    assert_eq!(stored.len(), 4);
    assert_eq!(stored[2].name, "hills #2");
    assert_eq!(stored[2].blocks, vec![timed(3, 2400)], "stored as written");
    assert_eq!(stored[3].name, "Short hills");
    assert!(stored[2].id != stored[3].id && stored[2].id.as_u128() > 0x101);
    assert!(!rig.view().share.review_open);
    assert_eq!(
        last_toast(&rig),
        (
            "Workouts imported".to_owned(),
            "2 workouts added to your library.".to_owned(),
            ToastTone::Info
        )
    );
    // The settings and the caps are not touched.
    assert_eq!(rig.app.view().settings, before.settings);
}

#[test]
fn nothing_is_stored_before_the_confirmation_or_after_cancel() {
    let mut rig = with_workouts(Rig::new(SimConfig::full_control()), mine());
    import(&mut rig, vec![("New", vec![timed(1, 800)])]);
    share(&mut rig, ShareIntent::Cancel);
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::SaveWorkouts(_)))
    );
    assert_eq!(rig.app.view().workouts.workouts.len(), 2);
}

#[test]
fn an_import_is_refused_while_a_run_is_open() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    let before = rig.commands.len();
    share(&mut rig, ShareIntent::Import);
    assert!(
        !rig.commands[before..]
            .iter()
            .any(|c| matches!(c, Command::FindWorkoutFile))
    );
    assert_eq!(
        last_toast(&rig),
        (
            "Workouts not imported".to_owned(),
            "Workouts cannot be imported while a run is open.".to_owned(),
            ToastTone::Warning
        )
    );
    // A file read before the run opened is let go when it arrives.
    let mut rig = Rig::connected();
    share(&mut rig, ShareIntent::Import);
    rig.ui(UiIntent::StartFreeRun);
    assert_eq!(rig.view().run.mode, RunMode::Free);
    rig.input(crate::model::Input::WorkoutFile(FileAnswer::Read(Ok((
        "late.fpworkouts".to_owned(),
        WorkoutFile {
            workouts: vec![Incoming {
                name: "Late".to_owned(),
                blocks: Ok(vec![timed(1, 800)]),
                paced: None,
            }],
        },
    )))));
    assert!(!rig.view().share.review_open);
}

#[test]
fn a_ticked_set_and_a_template_are_exported_as_workouts() {
    let mut rig = with_workouts(Rig::new(SimConfig::full_control()), mine());
    rig.ui(UiIntent::ShowTemplates(true));
    share(&mut rig, ShareIntent::StartSelecting);
    share(&mut rig, ShareIntent::Toggle(1));
    share(&mut rig, ShareIntent::Toggle(2));
    let view = rig.view().share;
    assert_eq!(view.export_label, "Export 2");
    assert_eq!(view.ticked[..3], [false, true, true]);
    share(&mut rig, ShareIntent::ExportSelected);
    let file = workout_file::parse(
        std::str::from_utf8(rig.workout_files.last().expect("written")).expect("text"),
    )
    .expect("readable");
    let names: Vec<_> = file.workouts.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(
        names,
        ["Tempo", "Anaerobic intervals"],
        "the template as a workout"
    );
    assert_eq!(last_toast(&rig).0, "Workouts exported");
    assert!(!rig.view().share.selecting);
    // One workout from the editor.
    share(&mut rig, ShareIntent::ExportOne(0));
    let file = workout_file::parse(
        std::str::from_utf8(rig.workout_files.last().expect("written")).expect("text"),
    )
    .expect("readable");
    assert_eq!(file.workouts.len(), 1);
    assert_eq!(file.workouts[0].blocks, Ok(mine()[0].blocks.clone()));
}

/// An imported step above the machine's maximum: the belt is held at the machine maximum,
/// the step ends by its time and the workout carries on.
#[test]
fn an_imported_step_above_the_machine_runs_at_its_maximum_and_the_workout_carries_on() {
    // Cap 25.0 km/h; the simulator's maximum is 20.0 km/h.
    let settings = Settings {
        cap_speed: 2500,
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    import(
        &mut rig,
        vec![("Fast", vec![timed(1, 2400), timed(1, 800)])],
    );
    let note = rig.view().share.rows[0].note.clone();
    assert_eq!(
        note,
        "Goes up to 24.0 km/h. Your treadmill goes up to 20.0 km/h: the belt stops rising there."
    );
    share(&mut rig, ShareIntent::Confirm);
    rig.start_belt();
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
    let sheet = rig.view().notices.start_confirm;
    assert!(sheet.visible && !sheet.over_cap);
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(50));
    let highest = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .max();
    assert_eq!(highest, Some(2000), "held at the machine maximum");
    assert_eq!(rig.sim_target(), 2000);
    assert_eq!(rig.view().run.workout.step_index, 0);
    // The step ends by its time and the next one runs.
    rig.advance(secs(20));
    assert_eq!(rig.view().run.workout.step_index, 1);
    rig.advance(secs(15));
    assert_eq!(rig.sim_target(), 800, "ramped down to the next step");
    rig.advance(secs(45));
    assert_eq!(rig.view().run.mode, RunMode::None, "finished");
}

/// An imported step above the user's limit is stored as written and runs held at the limit
/// (the rule for every workout, `held.rs`); the limit itself is untouched.
#[test]
fn an_imported_step_above_the_user_limit_runs_held_at_the_limit() {
    let mut rig = Rig::connected();
    import(&mut rig, vec![("Fast", vec![timed(1, 1500)])]);
    assert_eq!(
        rig.view().share.rows[0].note,
        "Goes up to 15.0 km/h. Your limit is 12.0 km/h: the belt stops rising there."
    );
    share(&mut rig, ShareIntent::Confirm);
    rig.start_belt();
    rig.ui(UiIntent::SelectWorkout(0));
    assert!(rig.view().workouts.can_start);
    rig.ui(UiIntent::StartSelected);
    assert!(rig.view().notices.start_confirm.over_cap);
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(40));
    let highest = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .max();
    assert_eq!(highest, Some(1200), "held at the limit");
    assert_eq!(
        rig.view().settings.cap_speed,
        1200,
        "the limit is untouched"
    );
}

#[test]
fn an_imported_zone_step_runs_at_the_receivers_zone_and_a_foreign_zone_at_the_senders_speed() {
    use fennecpace_core::workout::zones::{ZoneId, ZoneKey, ZoneRef, default_range};
    let zone = |zone: ZoneRef, centi_kmh: u16| {
        Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Time(Duration::from_secs(300)),
            Target::Zone {
                zone,
                speed: Speed::from_centi_kmh(centi_kmh),
            },
        ))
    };
    let tempo = ZoneRef::Builtin(ZoneKey::Tempo);
    // The sender's own zone has an id the receiver happens to have too: never matched.
    let foreign = ZoneRef::Custom(ZoneId::from_u128(1));
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::PaceZone(
        crate::model::types::PaceAction::Add,
        0,
        0,
        String::new(),
    ));
    import(
        &mut rig,
        vec![
            ("Tempo day", vec![zone(tempo, 1500)]),
            ("Sender's own", vec![zone(foreign, 1137)]),
            ("Both", vec![zone(tempo, 1500), zone(foreign, 4)]),
            ("Plain", vec![timed(5, 900)]),
        ],
    );
    let view = rig.view().share;
    let mine = default_range(ZoneKey::Tempo).mid_speed();
    assert_eq!(
        view.rows[0].note,
        "Uses pace zones: it runs at your own zones."
    );
    assert_eq!(
        view.rows[0].peak_speed, 930,
        "the receiver's tempo, not 15.0"
    );
    assert_eq!(
        view.rows[1].note,
        "Used pace zones of the sender's own: imported at the sender's speeds."
    );
    assert_eq!(view.rows[1].peak_speed, 1140);
    assert_eq!(
        view.rows[2].note,
        "Uses pace zones: the built-in ones run at your own zones, the sender's own are \
         imported at the sender's speeds."
    );
    assert_eq!(view.rows[3].note, "");
    share(&mut rig, ShareIntent::Confirm);
    let Some(Command::SaveWorkouts(stored)) = rig.commands.last().cloned() else {
        panic!("stored");
    };
    assert_eq!(
        stored[0].blocks,
        vec![zone(tempo, mine.centi_kmh())],
        "still a zone step, at the receiver's speed"
    );
    assert_eq!(stored[1].blocks, vec![timed(5, 1140)], "a fixed speed now");
    // A foreign zone slower than the grid is 0.1 km/h, never a step without a speed.
    assert_eq!(
        stored[2].blocks,
        vec![zone(tempo, mine.centi_kmh()), timed(5, 10)]
    );
}
