//! Workout runs end to end.

use std::time::Duration;

use fennecpace_core::units::{Pace, Speed};
use fennecpace_core::workout::model::{Block, Step, StepEnd, StepKind, Target, Workout, WorkoutId};
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_ftms::codec::range::SpeedRange;

use super::{Rig, secs};
use crate::model::view::{self, RunMode, StepState, TargetKind};
use crate::model::{App, Settings, SimOp, UiIntent};
use fennecpace_sim::SimConfig;

/// Opens the reference workout (the first template) with the belt running.
fn open_reference(rig: &mut Rig) {
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
}

#[test]
fn templates_are_listed_when_shown() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ShowTemplates(true));
    let names: Vec<String> = rig
        .view()
        .workouts
        .workouts
        .iter()
        .map(|w| w.name.clone())
        .collect();
    assert_eq!(
        names,
        [
            "Anaerobic intervals",
            "5 × 1 km",
            "1 km on / 1 km off",
            "400 m repeats",
            "800 m repeats",
            "1 min on / 1 min off",
            "30 s on / 15 s off",
            "Pyramid",
            "Tempo run",
            "Cruise intervals",
            "Progression run",
            "Hill pyramid",
            "Hill sprints",
            "Long hill repeats",
            "Rolling hills",
            "Strides",
            "Flying sprints",
            "Fartlek run",
            "Surges",
            "Recovery run",
            "Easy run",
            "Long run, faster finish"
        ]
    );
    let view = rig.view().workouts;
    // 58:40 planned; peak 5:30 /km is 10.91 km/h, within the default cap of 12.
    assert_eq!(view.selected_duration_s, 3520);
    assert_eq!(view.selected_peak_speed, 1091);
    assert!(view.selected_within_limits);
    assert!(view.workouts.iter().all(|w| !w.over_cap));
}

#[test]
fn paste_errors_are_shown_and_a_valid_paste_on_a_template_is_kept() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::PasteEdited("15:00@".to_owned()));
    let view = rig.view().workouts;
    assert!(
        view.paste_error.starts_with("Expected"),
        "{}",
        view.paste_error
    );
    rig.ui(UiIntent::PasteEdited(
        "5:00@8kmh + 3x(1:00@10kmh + 1:00@7kmh)".to_owned(),
    ));
    assert_eq!(rig.view().workouts.paste_error, "");
    rig.ui(UiIntent::PasteApply(
        "5:00@8kmh + 3x(1:00@10kmh + 1:00@7kmh)".to_owned(),
    ));
    let view = rig.view().workouts;
    assert_eq!(view.workouts.len(), 1, "the templates are hidden again");
    assert_eq!(view.selected_index, 0);
    assert_eq!(view.selected_name, "Pasted workout");
    assert!(!view.selected_builtin);
    // Skip last recovery: 5:00 + 3 × 1:00 + 2 × 1:00.
    assert_eq!(view.selected_duration_s, 5 * 60 + 5 * 60);
}

// A workout above the user's limit starts and is held at the limit: see `held.rs`.

#[test]
fn workout_above_the_machine_but_within_the_cap_says_so_and_is_held_at_the_machine_maximum() {
    // Cap 25.0 km/h, for a faster machine; the simulator goes up to 20.0 km/h.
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
    rig.start_belt();
    rig.ui(UiIntent::PasteApply("2:00@22kmh".to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    let sheet = rig.view().notices.start_confirm;
    assert!(sheet.visible && !sheet.over_cap);
    assert_eq!(sheet.peak_speed, 2200, "the plan's number");
    assert_eq!(sheet.first_speed, 2000, "what the belt will be sent");
    assert_eq!(
        sheet.held_note,
        "This treadmill goes up to 20.0 km/h; faster steps are held there."
    );
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(60));
    let highest = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .max();
    assert_eq!(highest, Some(2000));
    assert_eq!(rig.sim_target(), 2000);
}

#[test]
fn workout_at_the_machine_maximum_has_no_held_note() {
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
    rig.start_belt();
    rig.ui(UiIntent::PasteApply("2:00@20kmh".to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    let sheet = rig.view().notices.start_confirm;
    assert!(sheet.visible && !sheet.over_cap);
    assert_eq!(sheet.first_speed, 2000);
    assert_eq!(sheet.held_note, "");
}

#[test]
fn workout_never_changes_the_belt_before_the_start_confirmation() {
    let mut rig = Rig::connected();
    open_reference(&mut rig);
    let belt = rig.sim_target();
    let before = rig.write_count();
    rig.ui(UiIntent::SetTodayOffset(-5));
    rig.advance(secs(30));
    assert!(rig.view().notices.start_confirm.visible);
    assert!(rig.moving_writes_since(before).is_empty());
    assert_eq!(rig.sim_target(), belt);
    assert_eq!(rig.view().run.workout.total_elapsed_s, 0);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(30));
    assert!(!rig.view().notices.start_confirm.visible);
    assert!(!rig.moving_writes_since(before).is_empty());
}

#[test]
fn reference_workout_runs_to_the_end_with_one_skip_and_one_extend() {
    let mut rig = Rig::connected();
    open_reference(&mut rig);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(60));
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::Workout);
    assert_eq!(run.steps.len(), 21);
    assert_eq!(run.steps[0].state, StepState::Current);
    // Warm-up at 7:30 /km = 8.0 km/h, reached by ramping.
    assert_eq!(rig.sim_target(), 800);
    rig.ui(UiIntent::ExtendStep(30));
    assert_eq!(rig.view().run.workout.step_total_s, 15 * 60 + 30);
    // Into the first work step (10.9 km/h): the step change ramps the belt up.
    rig.advance_by(secs(15 * 60), Duration::from_millis(500));
    let progress = rig.view().run.workout;
    assert_eq!(progress.step_index, 1);
    assert!(progress.in_repeat);
    assert_eq!(rig.sim_target(), 1090);
    // Skip the first recovery part-way.
    rig.advance(secs(30));
    assert_eq!(rig.view().run.workout.step_index, 2);
    rig.ui(UiIntent::SkipStep);
    assert_eq!(rig.view().run.workout.step_index, 3);
    rig.advance_by(secs(60 * 60), Duration::from_millis(500));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None, "finished and stopped");
    assert_eq!(view.history.runs.len(), 1);
    assert_eq!(view.history.runs[0].name, "Anaerobic intervals");
    // Each of the 21 steps is a lap, the skipped one included.
    assert_eq!(view.history.detail.laps.len(), 21);
    assert!(view.history.detail.laps.iter().all(|l| !l.auto));
}

#[test]
fn add_rep_and_today_offset_change_the_plan() {
    let mut rig = Rig::connected();
    open_reference(&mut rig);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance_by(secs(15 * 60 + 10), Duration::from_millis(500));
    assert!(rig.view().run.workout.in_repeat);
    rig.ui(UiIntent::AddRep);
    assert_eq!(rig.view().run.workout.step_count, 23);
    rig.ui(UiIntent::SetTodayOffset(10));
    rig.advance(secs(20));
    // 5:40 /km = 10.59 km/h, which the simulator rounds down to its own 0.1 steps.
    assert_eq!(rig.view().run.workout.today_offset_s, 10);
    assert_eq!(rig.sim_target(), 1050);
}

#[test]
fn console_override_mid_step_is_followed_then_back_to_plan() {
    let mut rig = Rig::connected();
    open_reference(&mut rig);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(30));
    assert_eq!(rig.sim_target(), 800);
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-190)));
    rig.advance(secs(1));
    let notice = rig.view().notices.console_override;
    assert!(notice.visible);
    assert_eq!(notice.target, TargetKind::Speed);
    assert_eq!(notice.console_value, 610);
    assert_eq!(notice.plan_value, 800);
    assert!(notice.has_plan);
    assert!(notice.in_workout);
    assert!(rig.view().run.workout.target_overridden);
    let before = rig.write_count();
    rig.advance(secs(3));
    assert!(
        !rig.writes_since(before)
            .iter()
            .any(|r| matches!(r, Request::SetTargetSpeed(_))),
        "the console value is not overwritten"
    );
    assert_eq!(rig.sim_target(), 610);
    rig.ui(UiIntent::BackToPlan);
    rig.advance(secs(10));
    assert!(!rig.view().notices.console_override.visible);
    assert_eq!(rig.sim_target(), 800);
}

#[test]
fn a_second_console_change_in_a_step_still_offers_the_plan() {
    let mut rig = Rig::connected();
    open_reference(&mut rig);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-190)));
    rig.advance(secs(1));
    rig.ui(UiIntent::KeepConsoleValue);
    // The step follows the console now; the console changes the speed once more.
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.advance(secs(1));
    let notice = rig.view().notices.console_override;
    assert!(notice.visible);
    assert_eq!(notice.console_value, 510);
    assert!(notice.has_plan);
    assert_eq!(notice.plan_value, 800, "the step's plan, not zero");
    rig.ui(UiIntent::BackToPlan);
    rig.advance(secs(10));
    assert_eq!(rig.sim_target(), 800);
}

#[test]
fn keep_console_value_holds_until_the_next_step() {
    let mut rig = Rig::connected();
    open_reference(&mut rig);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-190)));
    rig.ui(UiIntent::KeepConsoleValue);
    rig.advance(secs(10));
    assert!(!rig.view().notices.console_override.visible);
    assert_eq!(rig.sim_target(), 610);
    rig.ui(UiIntent::SkipStep);
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 1090, "the next step sends its own target");
}

#[test]
fn the_console_message_goes_by_itself_after_five_seconds_and_keeps_the_console_value() {
    let mut rig = Rig::connected();
    open_reference(&mut rig);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-190)));
    rig.advance(secs(4));
    assert!(rig.view().notices.console_override.visible);
    // Another change is a new message with its own five seconds.
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.advance(secs(4));
    assert!(rig.view().notices.console_override.visible);
    let before = rig.write_count();
    rig.advance(secs(2));
    assert!(!rig.view().notices.console_override.visible);
    assert!(rig.view().run.workout.target_overridden);
    assert_eq!(rig.writes_since(before), &[], "going away sends nothing");
    assert_eq!(rig.sim_target(), 510);
    rig.ui(UiIntent::SkipStep);
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 1090, "the next step takes over");
}

#[test]
fn speed_and_incline_changed_on_the_console_are_one_message() {
    let mut rig = Rig::connected();
    open_reference(&mut rig);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-190)));
    rig.advance(secs(1));
    assert!(!rig.view().notices.console_override.has_other);
    rig.ui(UiIntent::Sim(SimOp::ChangeIncline(10)));
    rig.advance(secs(1));
    let notice = rig.view().notices.console_override;
    assert!(notice.visible && notice.has_other);
    assert_eq!(notice.target, TargetKind::Incline);
    assert_eq!((notice.other_value, notice.other_plan), (610, 800));
    // Speed again: still both, each with its newest value.
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.advance(secs(1));
    let notice = rig.view().notices.console_override;
    assert_eq!(notice.target, TargetKind::Speed);
    assert_eq!(notice.console_value, 510);
    assert!(notice.has_other);
    // Back to plan is for both.
    rig.ui(UiIntent::BackToPlan);
    rig.advance(secs(10));
    assert_eq!(rig.sim_target(), 800);
    assert!(!rig.view().run.workout.target_overridden);
    assert!(!rig.view().notices.console_override.visible);
}

/// A machine that counts in miles (0.80 to 19.32 km/h in steps of 0.16): the steps of a workout
/// are written as planned, not rounded to its increment.
#[test]
fn the_steps_of_a_workout_are_written_exactly_on_a_machine_that_counts_in_miles() {
    let step = |target| Block::Step(Step::new(StepKind::Work, StepEnd::Time(secs(30)), target));
    let workout = Workout {
        id: WorkoutId::from_u128(0x2024),
        name: "Fine".to_owned(),
        blocks: vec![
            step(Target::Speed(Speed::from_centi_kmh(1000))),
            step(Target::Speed(Speed::from_centi_kmh(1005))),
            step(Target::Pace(Pace::from_secs_per_km(330))),
        ],
    };
    let mut config = SimConfig::full_control();
    config.speed_range = SpeedRange::new(80, 1932, 16).unwrap();
    let mut rig = Rig::new(config);
    let app = std::mem::replace(&mut rig.app, App::new(Settings::default(), None));
    rig.app = app.with_workouts(vec![workout]);
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    let mut held = Vec::new();
    for _ in 0..3 {
        let from = rig.write_count();
        rig.advance(secs(25));
        held.extend(rig.writes_since(from).iter().rev().find_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        }));
        rig.advance(secs(5));
    }
    assert_eq!(held, [1000, 1005, 1091]);
}

#[test]
fn the_start_sheet_says_how_long_the_first_step_is() {
    for (text, end, seconds, metres) in [
        ("2:00@9kmh", view::StepEnd::Time, 120, 0),
        ("1km@9kmh", view::StepEnd::Distance, 0, 1000),
    ] {
        let mut rig = Rig::connected();
        rig.ui(UiIntent::PasteApply(text.to_owned()));
        rig.ui(UiIntent::SaveWorkout);
        rig.ui(UiIntent::StartSelected);
        let sheet = rig.view().notices.start_confirm;
        assert!(sheet.visible, "{text}");
        assert_eq!(
            (
                sheet.first_end,
                sheet.first_duration_s,
                sheet.first_distance_m
            ),
            (end, seconds, metres),
            "{text}"
        );
    }
}

/// Runs `shorthand` on a started belt.
fn run_shorthand(shorthand: &str) -> Rig {
    let mut rig = Rig::connected();
    let blocks = shorthand
        .parse::<fennecpace_core::workout::quick::QuickEntry>()
        .expect("valid shorthand")
        .blocks;
    let workout = Workout {
        id: WorkoutId::from_u128(0x77),
        name: "Sprints".to_owned(),
        blocks,
    };
    rig.app = std::mem::replace(&mut rig.app, App::new(Settings::default(), None))
        .with_workouts(vec![workout]);
    rig.start_belt();
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig
}

#[test]
fn a_step_without_a_target_walks_then_the_speed_is_the_runners_until_the_next_step() {
    let mut rig = run_shorthand("1:00@8kmh + 3:00@none + 1:00@3kmh + 3:00@none");
    rig.advance(secs(30));
    assert_eq!(rig.sim_target(), 800);
    rig.ui(UiIntent::SkipStep);
    rig.advance(secs(15));
    assert_eq!(rig.sim_target(), 300);
    let step = rig.view().run.steps[1].clone();
    assert!(step.no_target && step.state == StepState::Current);
    // Whatever the runner sets stays.
    rig.ui(UiIntent::QuickSpeed(600));
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 600);
    rig.ui(UiIntent::RequestSpeedDelta(-400));
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 200);
    rig.ui(UiIntent::QuickSpeed(600));
    rig.advance(secs(20));
    // The next step asks for the speed the last one began with: it is sent all the same.
    rig.ui(UiIntent::SkipStep);
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 300);
    // And so is the walking speed after a speed of the runner's own.
    rig.ui(UiIntent::QuickSpeed(600));
    rig.advance(secs(20));
    rig.ui(UiIntent::SkipStep);
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 300);
}

#[test]
fn the_walking_speed_of_a_step_without_a_target_is_the_setting() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::NewWorkout);
    rig.ui(UiIntent::SetTargetMode {
        block: 0,
        step: -1,
        mode: view::TargetMode::NoTarget,
    });
    let belt = |rig: &Rig| rig.view().workouts.editor_rows[0].belt_speed;
    let before = belt(&rig);
    assert_eq!(before, i32::from(rig.app.settings().gentle_stop_speed));
    rig.ui(UiIntent::ChangeGentleStopSpeed(50));
    assert_eq!(belt(&rig), before + 50);
    assert_eq!(rig.view().workouts.shorthand, "5:00@none");
}
