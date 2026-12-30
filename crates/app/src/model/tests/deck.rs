//! A deck that is inclined at 0 %: the run screen keeps the console's numbers, workouts and
//! saved runs have the real ones.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace_core::units::Incline;
use fennecpace_core::workout::model::{Block, Workout};

use super::{Rig, secs};
use crate::model::SimOp;
use crate::model::typed::Target;
use crate::model::{App, Settings, UiIntent};
use crate::test_route::on_hill;

/// A workout of one step at this incline (0.1 %).
fn at(incline: i16) -> Workout {
    let mut workout = on_hill();
    let Some(Block::Step(step)) = workout.blocks.first_mut() else {
        unreachable!("the workout is one step")
    };
    step.route = None;
    step.incline = Some(Incline::from_deci_percent(incline));
    workout
}

/// Connected to a treadmill that stands at 2 % where it shows 0 %.
fn rig(workout: Workout) -> Rig {
    let mut rig = Rig::connected();
    rig.app = std::mem::replace(&mut rig.app, App::new(Settings::default(), None))
        .with_workouts(vec![workout]);
    rig.ui(UiIntent::ChangeInclineOffset(20));
    assert_eq!(rig.view().connection.incline_offset, 20);
    rig
}

fn running(workout: Workout) -> Rig {
    let mut rig = rig(workout);
    rig.start_belt();
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(60));
    rig
}

#[test]
fn a_step_gets_the_deck_to_its_real_incline() {
    let rig = running(at(50));
    assert_eq!(rig.device.sim.state().target_incline, 30);
    let run = rig.view().run;
    assert_eq!(run.telemetry.incline, 30, "as on the console");
    assert_eq!(run.steps.first().expect("a step").incline, 50, "as planned");
}

#[test]
fn a_step_flatter_than_the_deck_gets_the_lowest_and_no_warning() {
    let rig = running(at(10));
    assert_eq!(rig.device.sim.state().target_incline, 0);
    assert!(rig.view().notices.recent.is_empty());
}

#[test]
fn plus_and_minus_and_the_limit_count_as_the_console_does() {
    let mut rig = rig(at(0));
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestIncline(30));
    rig.advance(secs(20));
    assert_eq!(rig.device.sim.state().target_incline, 30);
    rig.ui(UiIntent::RequestInclineDelta(5));
    rig.advance(secs(20));
    assert_eq!(rig.device.sim.state().target_incline, 35);
}

#[test]
fn the_start_sheet_compares_the_console_with_the_limit() {
    // The limit of 10 % on the console is 12 % in a workout.
    for (planned, console, over) in [(120, 100, false), (125, 105, true)] {
        let mut rig = rig(at(planned));
        rig.ui(UiIntent::StartSelected);
        let sheet = rig.view().notices.start_confirm;
        assert!(sheet.visible);
        assert_eq!((sheet.peak_incline, sheet.cap_incline), (console, 100));
        assert_eq!(sheet.first_incline, console.min(100));
        assert_eq!((sheet.over_cap, !sheet.held_note.is_empty()), (over, over));
    }
}

#[test]
fn a_console_change_is_compared_with_the_plan_in_the_same_numbers() {
    let mut rig = running(at(50));
    rig.ui(UiIntent::Sim(SimOp::ChangeIncline(30)));
    rig.advance(secs(2));
    let sheet = rig.view().notices.console_override;
    assert!(sheet.visible);
    assert_eq!((sheet.console_value, sheet.plan_value), (60, 30));
}

#[test]
fn a_saved_run_has_the_real_incline() {
    let mut rig = running(at(50));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(60));
    let run = rig.stored_runs.last().expect("the run was saved");
    assert_eq!(run.info.max_incline, Some(Incline::from_deci_percent(50)));
}

#[test]
fn the_offset_is_set_on_a_connected_treadmill_outside_a_run_and_within_its_range() {
    let mut rig = rig(at(0));
    let offset = |rig: &Rig| rig.view().connection.incline_offset;
    rig.ui(UiIntent::ChangeInclineOffset(1000));
    assert_eq!(offset(&rig), 50);
    assert!(!rig.view().connection.incline_offset_room.raise);
    rig.ui(UiIntent::ChangeInclineOffset(-1000));
    assert_eq!(offset(&rig), 0);
    assert!(!rig.view().connection.incline_offset_room.lower);
    rig.ui(UiIntent::TypeValue(
        Target::InclineOffset,
        "1,5 %".to_owned(),
    ));
    assert_eq!(offset(&rig), 15);
    rig.ui(UiIntent::StartFreeRun);
    rig.ui(UiIntent::ChangeInclineOffset(5));
    assert_eq!(offset(&rig), 15, "not within a run");
    assert!(!rig.view().connection.incline_offset_open);
    let unconnected = Rig::new(fennecpace_sim::SimConfig::full_control());
    assert!(!unconnected.view().connection.incline_offset_open);
}
