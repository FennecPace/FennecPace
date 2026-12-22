//! A workout that asks for more than the user's limit starts, and its steps run held at the
//! limit: the lower of the user's limit and the machine's maximum, through the belt
//! controller's clamp. Run on the simulator (0.1 to 20.0 km/h, 0 to 15 %).

use std::time::Duration;

use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::SimConfig;

use super::{Rig, secs};
use crate::model::UiIntent;
use crate::model::settings::Settings;
use crate::model::types::Units;
use crate::model::view::RunMode;
use crate::model::workouts::Hold;

fn rig_with(settings: Settings) -> Rig {
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.start_belt();
    rig
}

/// Pastes `shorthand` as a saved workout and opens its start sheet.
fn open(rig: &mut Rig, shorthand: &str) {
    rig.ui(UiIntent::PasteApply(shorthand.to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
}

fn speeds(writes: &[Request]) -> Vec<u16> {
    writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(v) => Some(*v),
            _ => None,
        })
        .collect()
}

fn inclines(writes: &[Request]) -> Vec<i16> {
    writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetInclination(v) => Some(*v),
            _ => None,
        })
        .collect()
}

#[test]
fn a_step_above_the_user_limit_starts_and_runs_held_at_the_limit() {
    // Limit 12.0 km/h (the default) on a 20.0 km/h machine; the step asks for 24.0.
    let mut rig = rig_with(super::rig_settings());
    rig.ui(UiIntent::PasteApply(
        "1:00@8kmh + 1:00@24kmh + 1:00@8kmh".to_owned(),
    ));
    let view = rig.view().workouts;
    assert!(view.can_start, "Start is not refused");
    assert!(!view.selected_within_limits, "still marked");
    assert_eq!(
        view.cap_message,
        "Step 2 (Run) asks 24.0 km/h; it is held at your speed limit of 12.0 km/h."
    );
    assert!(view.editor_rows[1].over_cap);
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    let sheet = rig.view().notices.start_confirm;
    assert!(sheet.visible && sheet.over_cap);
    assert_eq!(sheet.peak_speed, 2400, "the plan's number");
    assert_eq!(
        sheet.held_note,
        "Your limit is 12.0 km/h; faster steps are held there. Change it in Settings, Treadmill."
    );
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmStart);
    assert!(!rig.view().notices.start_confirm.visible, "confirmed");
    // Into the held step, long enough for any ramp.
    rig.advance(secs(110));
    let run = rig.view().run;
    assert_eq!(run.workout.step_index, 1);
    assert_eq!(
        speeds(rig.writes_since(before)).into_iter().max(),
        Some(1200)
    );
    assert_eq!(rig.sim_target(), 1200);
    // The list shows what the workout asks and that the step is held.
    let step = &run.steps[1];
    assert_eq!(
        (step.speed, step.speed_held, step.held_speed),
        (2400, true, 1200)
    );
    assert!(!run.steps[0].speed_held && !run.steps[2].speed_held);
    // The step ends on its time and the workout carries on.
    rig.advance(secs(9));
    assert_eq!(rig.view().run.workout.step_index, 1);
    rig.advance(secs(2));
    assert_eq!(rig.view().run.workout.step_index, 2);
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 800);
    rig.advance(secs(45));
    assert_eq!(rig.view().run.mode, RunMode::None, "finished");
    // Nothing was ever written above the limit, and the limit is as it was.
    assert!(speeds(rig.writes_since(before)).iter().all(|&v| v <= 1200));
    assert_eq!(rig.view().settings.cap_speed, 1200);
}

#[test]
fn with_a_limit_above_the_machine_the_step_is_held_at_the_machine_maximum() {
    // Limit 25.0 km/h on the 20.0 km/h machine.
    let mut rig = rig_with(Settings {
        cap_speed: 2500,
        ..super::rig_settings()
    });
    open(&mut rig, "1:00@8kmh + 1:00@24kmh + 1:00@8kmh");
    let sheet = rig.view().notices.start_confirm;
    assert!(!sheet.over_cap, "within the user's limit");
    assert_eq!(
        sheet.held_note,
        "This treadmill goes up to 20.0 km/h; faster steps are held there."
    );
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(115));
    assert_eq!(
        speeds(rig.writes_since(before)).into_iter().max(),
        Some(2000)
    );
    assert_eq!(rig.sim_target(), 2000);
    let step = &rig.view().run.steps[1];
    assert_eq!(
        (step.speed, step.speed_held, step.held_speed),
        (2400, true, 2000)
    );
    rig.advance(secs(6));
    assert_eq!(rig.view().run.workout.step_index, 2);
}

#[test]
fn a_held_step_that_ends_by_distance_still_ends_later() {
    // 400 m at 24 km/h would take 1:00; at the limit of 12 km/h it takes 2:00 and more (the
    // belt first has to get there).
    let mut rig = rig_with(super::rig_settings());
    open(&mut rig, "400m@24kmh + 1:00@8kmh");
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(90));
    assert_eq!(
        rig.view().run.workout.step_index,
        0,
        "not over at the asked pace's time"
    );
    assert_eq!(rig.sim_target(), 1200);
    rig.advance(secs(60));
    assert_eq!(
        rig.view().run.workout.step_index,
        1,
        "over once the distance is run"
    );
}

#[test]
fn a_step_above_the_incline_limit_runs_held_at_it() {
    // Incline limit 10 % (the default) on a machine that goes to 15 %.
    let mut rig = rig_with(super::rig_settings());
    open(&mut rig, "1:00@8kmh,12% + 1:00@8kmh,2%");
    let sheet = rig.view().notices.start_confirm;
    assert!(sheet.over_cap);
    assert_eq!(sheet.first_incline, 100, "what the deck will be sent");
    assert_eq!(
        sheet.held_note,
        "Your limit is 10 %; steeper steps are held there. Change it in Settings, Treadmill."
    );
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(50));
    assert_eq!(
        inclines(rig.writes_since(before)).into_iter().max(),
        Some(100)
    );
    let step = &rig.view().run.steps[0];
    assert_eq!(
        (step.incline, step.incline_held, step.held_incline),
        (120, true, 100)
    );
    rig.advance(secs(11));
    assert_eq!(rig.view().run.workout.step_index, 1, "ended on time");
    assert_eq!(rig.view().settings.cap_incline, 100);
}

#[test]
fn ramp_lead_goes_no_higher_than_the_limit_before_a_held_step() {
    let mut rig = rig_with(Settings {
        ramp_lead: true,
        ..super::rig_settings()
    });
    open(&mut rig, "2:00@8kmh + 1:00@24kmh + 1:00@13kmh + 1:00@8kmh");
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmStart);
    // The lead starts inside the first step, towards the limit and no further.
    rig.advance(secs(119));
    assert_eq!(
        rig.view().run.workout.step_index,
        0,
        "step times do not change"
    );
    let led = speeds(rig.writes_since(before));
    assert!(
        led.iter().any(|&v| v > 800),
        "the rise began early: {led:?}"
    );
    assert!(led.iter().all(|&v| v <= 1200), "{led:?}");
    rig.advance(secs(2));
    assert_eq!(rig.view().run.workout.step_index, 1);
    assert_eq!(rig.sim_target(), 1200, "at the limit as the step starts");
    // Held step to held step: both run at the limit, so there is nothing to lead and
    // nothing new to write.
    let held = rig.write_count();
    rig.advance(secs(100));
    assert_eq!(rig.view().run.workout.step_index, 2);
    assert_eq!(speeds(rig.writes_since(held)), [] as [u16; 0]);
    assert_eq!(rig.sim_target(), 1200);
    rig.advance(secs(25));
    assert_eq!(rig.view().run.workout.step_index, 3);
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 800);
    assert!(speeds(rig.writes_since(before)).iter().all(|&v| v <= 1200));
}

#[test]
fn a_step_at_the_limit_is_not_held_and_one_increment_above_is() {
    let mut rig = rig_with(super::rig_settings());
    open(&mut rig, "1:00@12kmh");
    let sheet = rig.view().notices.start_confirm;
    assert!(!sheet.over_cap);
    assert_eq!(sheet.held_note, "");
    rig.ui(UiIntent::CancelStart);
    open(&mut rig, "1:00@12.1kmh");
    let sheet = rig.view().notices.start_confirm;
    assert!(sheet.over_cap);
    assert_eq!(sheet.first_speed, 1200);
    assert!(sheet.held_note.starts_with("Your limit is 12.0 km/h;"));
}

fn caps(speed: u16, incline: i16) -> UserCaps {
    UserCaps::new(
        Speed::from_centi_kmh(speed),
        Incline::from_deci_percent(incline),
    )
}

#[test]
fn the_hold_is_the_lower_of_limit_and_machine_and_names_the_one_that_holds() {
    // Limit below the machine: the limit holds, on both axes.
    let hold = Hold::new(&caps(1200, 100), Some(2000), Some(150));
    assert_eq!((hold.speed, hold.incline), (1200, 100));
    assert_eq!(
        hold.note(2400, 120, Units::Metric),
        "Your limit is 12.0 km/h; faster steps are held there. Your limit is 10 %; steeper \
         steps are held there. Change them in Settings, Treadmill."
    );
    // Limit equal to the machine's maximum: raising it would change nothing, so the machine
    // is named.
    let hold = Hold::new(&caps(2000, 150), Some(2000), Some(150));
    assert_eq!(
        hold.note(2400, 160, Units::Metric),
        "This treadmill goes up to 20.0 km/h; faster steps are held there. This treadmill \
         goes up to 15 %; steeper steps are held there."
    );
    // No machine known: the limit is all there is.
    let hold = Hold::new(&caps(1200, 100), None, None);
    assert_eq!((hold.speed, hold.incline), (1200, 100));
    assert_eq!(hold.held_speed(1200), None);
    assert_eq!(hold.held_speed(1201), Some(1200));
    assert_eq!(hold.held_incline(100), None);
    assert_eq!(hold.held_incline(101), Some(100));
    assert_eq!(hold.note(1200, 100, Units::Metric), "");
}

#[test]
fn nothing_is_written_before_the_confirmation_of_a_held_workout() {
    let mut rig = rig_with(super::rig_settings());
    let before = rig.write_count();
    open(&mut rig, "1:00@24kmh");
    rig.advance(Duration::from_secs(10));
    assert!(rig.view().notices.start_confirm.visible);
    assert!(rig.moving_writes_since(before).is_empty());
}

#[test]
fn plus_is_off_at_the_limit_and_minus_brings_it_back() {
    let mut rig = rig_with(Settings {
        cap_speed: 1000,
        cap_incline: 40,
        ..super::rig_settings()
    });
    rig.ui(UiIntent::StartFreeRun);
    rig.ui(UiIntent::RequestSpeed(990));
    rig.ui(UiIntent::RequestIncline(35));
    rig.advance(secs(30));
    let run = rig.view().run;
    assert!(!run.speed_at_limit, "one step is left");
    assert!(!run.incline_at_limit, "one step is left");
    rig.ui(UiIntent::RequestSpeedDelta(10));
    rig.ui(UiIntent::RequestInclineDelta(5));
    rig.advance(secs(10));
    let run = rig.view().run;
    assert_eq!((run.targets.speed, run.targets.incline), (1000, 40));
    assert!(run.speed_at_limit);
    assert!(run.incline_at_limit);
    rig.ui(UiIntent::RequestSpeedDelta(-10));
    rig.ui(UiIntent::RequestInclineDelta(-5));
    rig.advance(secs(10));
    let run = rig.view().run;
    assert_eq!((run.targets.speed, run.targets.incline), (990, 35));
    assert!(!run.speed_at_limit);
    assert!(!run.incline_at_limit);
}
