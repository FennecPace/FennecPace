//! Run files end to end: a workout's plan is kept with the run and shown in the History, a
//! run is exported as the app's own file and imported on another device, and a run is
//! played back in the History.

use fennecpace_core::session::RunId;
use fennecpace_core::units::Speed;
use fennecpace_core::workout::model::{Block, StepEnd, Target, Workout};
use fennecpace_sim::SimConfig;

use super::{Rig, rig_settings, secs};
use crate::backup::pick::{Picked, PickedFile};
use crate::model::history::{self, StoredRun};
use crate::model::types::SettingKey;
use crate::model::view::ToastTone;
use crate::model::workout_share::ShareIntent;
use crate::model::workout_share::zwo::PaceEdit;
use crate::model::{Command, Input, UiIntent};
use crate::run_export::RunFormat;

/// A connected rig.
fn rig() -> Rig {
    let mut rig = Rig::with(
        rig_settings(),
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig
}

/// Starts the second template, runs `seconds` of it and stops.
fn workout_run(rig: &mut Rig, seconds: u64) {
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(seconds));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(15));
    rig.ui(UiIntent::FinishRun);
}

fn free_run(rig: &mut Rig, seconds: u64) {
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(seconds));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(15));
    rig.ui(UiIntent::FinishRun);
}

fn saved(rig: &Rig) -> Vec<StoredRun> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            Command::SaveRun(run) => Some((**run).clone()),
            _ => None,
        })
        .collect()
}

fn last_toast(rig: &Rig) -> (String, String, ToastTone) {
    let toast = rig
        .view()
        .notices
        .toasts
        .last()
        .cloned()
        .unwrap_or_default();
    (toast.title, toast.message, toast.tone)
}

/// The run file of the run selected in `rig`'s History, read as the importing side reads it.
fn exported(rig: &mut Rig) -> Result<Box<StoredRun>, String> {
    rig.ui(UiIntent::ExportRun(RunFormat::Own));
    let (name, bytes, _mime) = rig.run_files.last().cloned().unwrap_or_default();
    assert!(crate::run_file::is_run_file_name(&name), "{name}");
    crate::run_file::parse(&String::from_utf8_lossy(&bytes)).map(Box::new)
}

#[test]
fn a_workout_run_keeps_its_plan_and_the_history_shows_it() {
    let mut rig = rig();
    workout_run(&mut rig, 10);
    let runs = saved(&rig);
    let plan = runs.first().and_then(|r| r.info.plan.clone());
    assert!(plan.as_ref().is_some_and(|p| !p.blocks.is_empty()));
    assert!(plan.as_ref().is_some_and(|p| !p.completed && p.steps > 1));
    let detail = rig.view().history.detail;
    assert!(!detail.plan.is_empty());
    assert!(detail.plan_peak > 0);
    assert!(
        detail.plan_note.starts_with("stopped in step 1 of "),
        "{}",
        detail.plan_note
    );
}

#[test]
fn a_free_run_has_no_plan() {
    let mut rig = rig();
    free_run(&mut rig, 20);
    assert_eq!(
        saved(&rig).first().map(|r| r.info.plan.is_some()),
        Some(false)
    );
    let detail = rig.view().history.detail;
    assert!(detail.plan.is_empty());
    assert_eq!(detail.plan_note, "");
}

#[test]
fn an_exported_run_is_imported_on_another_device_with_its_plan() {
    let mut athlete = rig();
    workout_run(&mut athlete, 10);
    let file = exported(&mut athlete);
    let original = saved(&athlete).remove(0);

    let mut coach = rig();
    coach.run_pick = Some(file.clone());
    coach.ui(UiIntent::ImportRun);
    let stored = saved(&coach);
    assert_eq!(stored.len(), 1);
    assert!(stored[0].info.imported);
    assert_eq!(stored[0].info.plan, original.info.plan);
    assert_eq!(stored[0].samples, original.samples);
    let history = coach.view().history;
    assert_eq!(history.runs.len(), 1);
    assert!(history.runs[0].imported);
    assert_eq!(history.selected_index, 0);
    assert!(!history.detail.plan.is_empty());
    assert!(!history.detail.chart.is_empty());
    let (title, _, tone) = last_toast(&coach);
    assert_eq!((title.as_str(), tone), ("Run imported", ToastTone::Info));

    // The same file again: said, and nothing is stored twice.
    coach.run_pick = Some(file);
    coach.ui(UiIntent::ImportRun);
    assert_eq!(saved(&coach).len(), 1);
    assert_eq!(coach.view().history.runs.len(), 1);
    let (title, text, tone) = last_toast(&coach);
    assert_eq!(
        (title.as_str(), tone),
        ("Run not imported", ToastTone::Warning)
    );
    assert!(text.ends_with("is in your History already."), "{text}");
}

#[test]
fn the_athletes_own_run_is_not_marked_and_cannot_be_imported_back() {
    let mut rig = rig();
    free_run(&mut rig, 20);
    assert!(!rig.view().history.runs[0].imported);
    rig.run_pick = Some(exported(&mut rig));
    rig.ui(UiIntent::ImportRun);
    assert_eq!(saved(&rig).len(), 1);
    assert!(!rig.view().history.runs[0].imported);
    assert_eq!(last_toast(&rig).0, "Run not imported");
}

#[test]
fn an_imported_older_run_goes_below_a_newer_one_and_is_opened() {
    let mut athlete = rig();
    free_run(&mut athlete, 20);
    let file = exported(&mut athlete);

    let mut coach = rig();
    // The coach's own run starts later on the test clock.
    coach.advance(secs(600));
    free_run(&mut coach, 20);
    coach.run_pick = Some(file);
    coach.ui(UiIntent::ImportRun);
    let history = coach.view().history;
    let marks: Vec<bool> = history.runs.iter().map(|r| r.imported).collect();
    assert_eq!(marks, [false, true]);
    assert_eq!(history.selected_index, 1);
}

#[test]
fn a_file_that_is_no_run_is_said_and_changes_nothing() {
    let mut rig = rig();
    rig.run_pick = Some(Err(
        "notes.fprun cannot be imported: it is not a FennecPace run file.".to_owned(),
    ));
    rig.ui(UiIntent::ImportRun);
    assert!(saved(&rig).is_empty());
    assert!(rig.view().history.runs.is_empty());
    let (title, text, tone) = last_toast(&rig);
    assert_eq!(
        (title.as_str(), tone),
        ("Run not imported", ToastTone::Warning)
    );
    assert!(text.starts_with("notes.fprun cannot be imported"), "{text}");
}

#[test]
fn a_cancelled_pick_shows_nothing() {
    let mut rig = rig();
    let before = rig.view().notices.toasts.len();
    rig.ui(UiIntent::ImportRun);
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::FindRunFile))
    );
    assert_eq!(rig.view().notices.toasts.len(), before);
    assert!(rig.view().history.runs.is_empty());
}

#[test]
fn nothing_is_picked_during_a_run() {
    let mut rig = rig();
    rig.ui(UiIntent::StartFreeRun);
    rig.ui(UiIntent::ImportRun);
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::FindRunFile))
    );
}

/// A file handed to the app from outside under `name`, as a copy made for it.
fn open_from_outside(rig: &mut Rig, name: &str) {
    rig.ui(UiIntent::WorkoutShare(ShareIntent::Opened(Picked::File(
        PickedFile {
            path: std::path::PathBuf::from("/cache/opened/1.fprun"),
            name: name.to_owned(),
            copy: true,
        },
    ))));
}

fn discarded(rig: &Rig) -> usize {
    rig.commands
        .iter()
        .filter(|c| matches!(c, Command::DiscardWorkoutFile(_)))
        .count()
}

#[test]
fn a_run_file_opened_from_outside_is_imported() {
    let mut athlete = rig();
    free_run(&mut athlete, 20);
    let file = exported(&mut athlete);

    let mut coach = rig();
    coach.run_pick = Some(file);
    open_from_outside(&mut coach, "Fennecpace-Run-20261209-073015.FPRUN");
    assert!(coach.commands.iter().any(
        |c| matches!(c, Command::OpenRunFile { name, copy: true, .. } if name.ends_with(".FPRUN"))
    ));
    assert_eq!(coach.view().history.runs.len(), 1);
    assert_eq!(last_toast(&coach).0, "Run imported");
    // The driver removes the copy when it reads it: nothing for the model to discard.
    assert_eq!(discarded(&coach), 0);
}

#[test]
fn during_a_run_a_run_file_from_outside_is_refused_and_its_copy_let_go() {
    let mut rig = rig();
    rig.ui(UiIntent::StartFreeRun);
    open_from_outside(&mut rig, "coach.fprun");
    assert!(
        !rig.commands
            .iter()
            .any(|c| matches!(c, Command::OpenRunFile { .. }))
    );
    assert_eq!(discarded(&rig), 1);
    assert!(last_toast(&rig).1.starts_with("Finish your run first"));
}

/// Ticks the model for `seconds` without the treadmill (the replay needs none).
fn pass(rig: &mut Rig, seconds: u64) {
    for _ in 0..seconds {
        rig.input(crate::model::Input::Tick {
            elapsed: secs(1),
            now: fennecpace_core::session::UnixMillis(0),
        });
    }
}

#[test]
fn a_replay_starts_at_the_beginning_and_plays() {
    let mut rig = rig();
    free_run(&mut rig, 60);
    assert!(!rig.view().history.replay.open);
    rig.ui(UiIntent::ReplayOpen);
    let replay = rig.view().history.replay;
    assert!(replay.open && replay.playing);
    assert_eq!((replay.at_ms, replay.rate), (0, 100), "real time");
    assert!(replay.end_s >= 55, "{}", replay.end_s);
    pass(&mut rig, 2);
    let later = rig.view().history.replay;
    assert_eq!(later.at_ms, 2_000);
    rig.ui(UiIntent::ReplayRate(150));
    pass(&mut rig, 2);
    let later = rig.view().history.replay;
    assert_eq!(later.at_ms, 5_000, "two more seconds at 1.5x");
    assert!(later.speed > 0 && later.distance_m > 0);
    assert_eq!(later.step.number, 0, "a free run has no steps");
}

#[test]
fn a_replay_pauses_at_the_end_and_play_starts_over() {
    let mut rig = rig();
    free_run(&mut rig, 60);
    rig.ui(UiIntent::ReplayOpen);
    rig.ui(UiIntent::ReplayRate(300));
    pass(&mut rig, 25);
    let end = rig.view().history.replay;
    assert!(!end.playing, "paused at the end");
    assert_eq!(end.at_ms, end.end_s * 1000);
    rig.ui(UiIntent::ReplayPlay(true));
    let again = rig.view().history.replay;
    assert!(again.playing);
    assert_eq!(again.at_ms, 0);
}

#[test]
fn a_paused_replay_stands_still_and_seeks_within_the_run() {
    let mut rig = rig();
    free_run(&mut rig, 60);
    rig.ui(UiIntent::ReplayOpen);
    rig.ui(UiIntent::ReplayPlay(false));
    pass(&mut rig, 3);
    assert_eq!(rig.view().history.replay.at_ms, 0);
    rig.ui(UiIntent::ReplaySeek(30));
    assert_eq!(rig.view().history.replay.at_ms, 30_000);
    // Outside the run: held to its ends.
    rig.ui(UiIntent::ReplaySeek(-5));
    assert_eq!(rig.view().history.replay.at_ms, 0);
    rig.ui(UiIntent::ReplaySeek(100_000));
    let end = rig.view().history.replay;
    assert_eq!(end.at_ms, end.end_s * 1000);
}

#[test]
fn the_replay_speed_goes_by_steps_within_its_range() {
    let mut rig = rig();
    free_run(&mut rig, 60);
    rig.ui(UiIntent::ReplayOpen);
    let mut after = |intents: &[UiIntent]| {
        for intent in intents {
            rig.ui(intent.clone());
        }
        rig.view().history.replay.rate
    };
    assert_eq!(after(&[UiIntent::ReplayRateStep(5)]), 105);
    assert_eq!(after(&[UiIntent::ReplayRateStep(-5)]), 100);
    assert_eq!(after(&[UiIntent::ReplayRateStep(0)]), 100);
    // Off the grid: the next multiple.
    let off = UiIntent::ReplayRate(127);
    assert_eq!(after(&[off.clone(), UiIntent::ReplayRateStep(5)]), 130);
    assert_eq!(after(&[off, UiIntent::ReplayRateStep(-5)]), 125);
    for (asked, set) in [(-1, 25), (24, 25), (25, 25), (300, 300), (301, 300)] {
        assert_eq!(after(&[UiIntent::ReplayRate(asked)]), set);
    }
    assert_eq!(after(&[UiIntent::ReplayRateStep(5)]), 300, "the fastest");
    let slowest = [UiIntent::ReplayRate(25), UiIntent::ReplayRateStep(-5)];
    assert_eq!(after(&slowest), 25);
}

#[test]
fn a_replay_of_a_workout_run_names_the_step() {
    let mut rig = rig();
    workout_run(&mut rig, 10);
    rig.ui(UiIntent::ReplayOpen);
    let step = rig.view().history.replay.step;
    assert_eq!(step.number, 1);
    assert!(step.count > 1 && step.speed > 0);
    assert_eq!(step.done, 0);
    // The step ended with the recording: that is what is left of it, not its planned length.
    let end = rig.view().history.replay.end_s;
    assert_eq!(step.left_s, end);
    rig.ui(UiIntent::ReplaySeek(end));
    let step = rig.view().history.replay.step;
    assert_eq!((step.left_s, step.done), (0, 1000));
}

#[test]
fn closing_or_selecting_another_run_ends_the_replay() {
    let mut rig = rig();
    free_run(&mut rig, 60);
    free_run(&mut rig, 60);
    rig.ui(UiIntent::ReplayOpen);
    rig.ui(UiIntent::ReplayClose);
    assert!(!rig.view().history.replay.open);
    rig.ui(UiIntent::ReplayOpen);
    rig.ui(UiIntent::SelectRun(1));
    assert!(!rig.view().history.replay.open);
}

#[test]
fn a_replay_sends_nothing_to_the_treadmill() {
    let mut rig = rig();
    free_run(&mut rig, 60);
    let before = rig.commands.len();
    rig.ui(UiIntent::ReplayOpen);
    pass(&mut rig, 3);
    rig.ui(UiIntent::ReplaySeek(20));
    assert!(
        !rig.commands
            .iter()
            .skip(before)
            .any(|c| matches!(c, Command::Gatt(_))),
        "a replay only reads the recording"
    );
}

#[test]
fn a_replay_jumps_from_step_to_step() {
    let mut rig = rig();
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(20));
    rig.ui(UiIntent::SkipStep);
    rig.advance(secs(20));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(15));
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::ReplayOpen);
    rig.ui(UiIntent::ReplayPlay(false));
    let first = rig.view().history.replay;
    assert_eq!((first.step.number, first.previous_s), (1, 0));
    assert!(first.next_s > 0 && first.next_s < first.end_s);
    rig.ui(UiIntent::ReplaySeek(first.next_s));
    let second = rig.view().history.replay;
    assert_eq!(second.step.number, 2);
    assert_eq!(second.previous_s, 0, "just into a step: the one before");
    rig.ui(UiIntent::ReplaySeek(first.next_s + 5));
    assert_eq!(rig.view().history.replay.previous_s, first.next_s);
}

/// The run file of a short run made on another device.
fn file_of_another_device() -> Result<Box<StoredRun>, String> {
    let mut athlete = rig();
    free_run(&mut athlete, 20);
    exported(&mut athlete)
}

#[test]
fn a_file_picked_before_a_run_and_read_during_it_is_refused() {
    let file = file_of_another_device();
    let mut rig = rig();
    rig.ui(UiIntent::StartFreeRun);
    rig.input(Input::RunFile(file));
    assert!(saved(&rig).is_empty());
    assert!(rig.view().history.runs.is_empty());
    assert!(last_toast(&rig).1.starts_with("Finish your run first"));
}

#[test]
fn a_deleted_run_that_is_imported_again_cannot_also_be_undone() {
    let file = file_of_another_device();
    let mut coach = rig();
    coach.run_pick = Some(file.clone());
    coach.ui(UiIntent::ImportRun);
    coach.ui(UiIntent::DeleteRun(0));
    assert_ne!(coach.view().history.undo_text, "");
    coach.run_pick = Some(file);
    coach.ui(UiIntent::ImportRun);
    assert_eq!(coach.view().history.undo_text, "");
    assert!(coach.commands.contains(&Command::ForgetDeletedRun));
    coach.ui(UiIntent::UndoDeleteRun);
    assert_eq!(coach.view().history.runs.len(), 1);
}

#[test]
fn a_full_history_takes_no_import_and_loses_no_run() {
    let file = file_of_another_device();
    let mut coach = rig();
    let info = file.as_ref().map(|run| run.info.clone()).expect("a run");
    let full: Vec<_> = (0..history::MAX_RUNS)
        .map(|n| history::RunInfo {
            id: RunId::from_u128(n as u128 + 1),
            ..info.clone()
        })
        .collect();
    coach.input(Input::RunsLoaded(full));
    coach.run_pick = Some(file);
    coach.ui(UiIntent::ImportRun);
    assert!(saved(&coach).is_empty());
    assert_eq!(coach.view().history.runs.len(), history::MAX_RUNS);
    assert!(last_toast(&coach).1.starts_with("The History is full"));
}

#[test]
fn a_run_the_store_could_not_save_is_said() {
    let mut rig = rig();
    rig.input(Input::RunStoreFailed {
        title: "Run not saved",
        why: "No space left on device".to_owned(),
    });
    let (title, text, tone) = last_toast(&rig);
    assert_eq!(
        (title.as_str(), text.as_str(), tone),
        (
            "Run not saved",
            "No space left on device",
            ToastTone::Warning
        )
    );
    rig.input(Input::HeldRunsSaved(1));
    let (title, text, tone) = last_toast(&rig);
    assert_eq!((title.as_str(), tone), ("Run saved", ToastTone::Info));
    assert!(text.contains("is saved now"), "{text}");
}

#[test]
fn a_replay_names_no_step_when_the_laps_do_not_tell_it() {
    let mut rig = rig();
    workout_run(&mut rig, 10);
    let mut run = saved(&rig).remove(0);
    let plan = run.info.plan.as_mut().expect("a plan");
    // As after a step that was skipped before it began: done, but no lap of its own.
    plan.steps_done += 1;
    run.info.id = RunId::from_u128(7);
    let mut other = self::rig();
    other.input(Input::RunFile(Ok(Box::new(run.clone()))));
    other.ui(UiIntent::ReplayOpen);
    let replay = other.view().history.replay;
    assert!(replay.open);
    assert_eq!(replay.step.number, 0);
    // As after an added round: more steps than the kept plan has.
    let plan = run.info.plan.as_mut().expect("a plan");
    plan.steps_done -= 1;
    plan.steps += 2;
    run.info.id = RunId::from_u128(8);
    let mut other = self::rig();
    other.input(Input::RunFile(Ok(Box::new(run))));
    other.ui(UiIntent::ReplayOpen);
    assert_eq!(other.view().history.replay.step.number, 0);
}

#[test]
fn a_done_workout_is_exported_from_the_history_as_a_zwo_file() {
    let mut rig = rig();
    workout_run(&mut rig, 60);
    let run = saved(&rig).pop().expect("saved");
    let export = UiIntent::WorkoutShare(ShareIntent::ExportRunZwo);

    // Only with the setting on.
    rig.ui(UiIntent::SetOption(SettingKey::ZwoWorkouts, false));
    assert!(!rig.view().history.can_export_zwo);
    rig.ui(export.clone());
    assert!(!rig.view().share.format_open);

    rig.ui(UiIntent::SetOption(SettingKey::ZwoWorkouts, true));
    rig.ui(UiIntent::ZwoPace(PaceEdit::Typed("5:00".to_owned())));
    assert!(rig.view().history.can_export_zwo);
    rig.ui(export.clone());
    let sheet = rig.view().share;
    assert!(sheet.format_open && sheet.format_zwo && sheet.format_can_export);
    assert_eq!(sheet.zwift_pace, "5:00");
    // Zwift was chosen before: no other kind of file, and the sheet says so.
    assert!(sheet.format_only_zwo);
    assert_eq!(sheet.format_title, format!("“{}” to Zwift", run.info.name));
    rig.ui(UiIntent::WorkoutShare(ShareIntent::SetZwo(false)));
    assert!(rig.view().share.format_zwo);
    rig.ui(UiIntent::WorkoutShare(ShareIntent::ExportFormat));
    let (workout, pace) = rig
        .commands
        .iter()
        .rev()
        .find_map(|c| match c {
            Command::ExportZwo(workout, pace) => Some((workout.clone(), *pace)),
            _ => None,
        })
        .expect("exported");
    assert_eq!(pace.pace.secs_per_km(), 300);
    assert_eq!(workout.name, run.info.name);
    // What was run, not the plan: that has more steps than a minute of it.
    let seconds = |workout: &Workout| {
        let ends = workout.blocks.iter().flat_map(Block::steps).map(|s| s.end);
        ends.map(|end| match end {
            StepEnd::Time(time) => time.as_secs(),
            StepEnd::Distance(_) | StepEnd::Open => unreachable!("by time"),
        })
        .sum::<u64>()
    };
    let moving = run.info.moving_time.as_secs();
    assert!((moving - 10..=moving).contains(&seconds(&workout)));
    assert_ne!(workout.blocks, run.info.plan.expect("a plan").blocks);

    // A free run too: one speed, held to the Stop.
    free_run(&mut rig, 60);
    assert!(rig.view().history.can_export_zwo);
    rig.ui(export);
    rig.ui(UiIntent::WorkoutShare(ShareIntent::ExportFormat));
    let Some(Command::ExportZwo(workout, _)) = rig.commands.last() else {
        panic!("exported: {:?}", rig.commands.last());
    };
    let held = workout
        .blocks
        .iter()
        .flat_map(Block::steps)
        .map(|s| s.target);
    let ten = Target::Speed(Speed::from_centi_kmh(1000));
    assert_eq!(held.filter(|target| *target == ten).count(), 1);
}
