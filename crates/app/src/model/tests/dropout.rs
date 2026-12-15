//! A run on a link or a machine that does not behave: the clock and the speeds through a
//! dropout, the reconnect attempts, the Start button, and a whole workout on a difficult machine.

use std::time::Duration;

use fennecpace_core::safety::link::RUN_RECONNECT_DELAY;
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_sim::{BeltState, Quirks, Silence, SimConfig};

use super::{Rig, rig_settings, running_free, secs};
use crate::model::types::Command;
use crate::model::view::{DeviceStatus, RunMode, RunPhase};
use crate::model::{CONNECT_RETRY_DELAY, CONNECT_TRIES, START_WAIT, SimOp, UiIntent};

const TICK: Duration = Duration::from_millis(100);

fn quirky(quirks: Quirks) -> SimConfig {
    SimConfig {
        quirks,
        ..SimConfig::full_control()
    }
}

/// The workout, confirmed, on a belt that stands.
fn workout_on(config: SimConfig, steps: &str) -> Rig {
    let mut rig = Rig::with(rig_settings(), Some("simulated-treadmill"), config);
    rig.connect();
    rig.ui(UiIntent::PasteApply(steps.to_owned()));
    rig.ui(UiIntent::SaveWorkout);
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig
}

/// 8 km/h for a minute, then 12 km/h; 40 s of the first step are over.
fn forty_seconds_in() -> Rig {
    let mut rig = workout_on(SimConfig::full_control(), "1:00@8kmh + 2:00@12kmh");
    rig.start_belt();
    while rig.view().run.telemetry.elapsed_s < 40 {
        rig.advance(TICK);
    }
    assert_eq!(rig.sim_target(), 800);
    rig
}

fn connects(rig: &Rig) -> usize {
    rig.commands
        .iter()
        .filter(|c| matches!(c, Command::Connect(_)))
        .count()
}

// --- dropouts -----------------------------------------------------------------------------

#[test]
fn the_clock_and_the_plan_run_through_a_dropout_and_the_next_step_needs_no_tap() {
    let mut rig = forty_seconds_in();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(30));
    let view = rig.view();
    assert!(view.notices.link_lost.visible);
    assert_eq!(view.run.phase, RunPhase::Running);
    assert!(
        (69..=71).contains(&view.run.telemetry.elapsed_s),
        "{}",
        view.run.telemetry.elapsed_s
    );
    assert_eq!(view.run.workout.step_index, 1, "the plan went on");
    assert_eq!(rig.sim_target(), 800, "nothing could be sent");
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    for _ in 0..40 {
        rig.advance(TICK);
        assert!(!rig.view().notices.reconnect.visible, "no question");
    }
    let toasts = rig.view().notices.toasts;
    let toast = toasts.last().expect("a short warning");
    assert_eq!(toast.title, "Treadmill connection is back");
    assert_eq!(toast.message, "The run goes on. Speeding up to 12.0 km/h.");
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 1200);
    let steps: Vec<u16> = rig
        .writes_since(before)
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(v) => Some(*v),
            _ => None,
        })
        .collect();
    assert!(steps.len() > 1, "ramped, not jumped: {steps:?}");
}

#[test]
fn a_dropout_within_a_step_says_so_and_sends_nothing_faster() {
    let mut rig = running_free();
    let elapsed = rig.view().run.telemetry.elapsed_s;
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(5));
    let view = rig.view();
    assert!(!view.notices.link_lost.visible && !view.notices.reconnect.visible);
    assert_eq!(
        view.notices.toasts.last().map(|t| t.message.as_str()),
        Some("The run goes on.")
    );
    assert!((9..=11).contains(&(view.run.telemetry.elapsed_s - elapsed)));
    assert_eq!(rig.sim_target(), 1000);
}

#[test]
fn a_speed_changed_on_the_treadmill_meanwhile_is_asked_about_and_holds_the_clock() {
    let mut rig = forty_seconds_in();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(25));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-200)));
    rig.advance(secs(5));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(5));
    let before = rig.write_count();
    let view = rig.view();
    assert!(view.notices.reconnect.visible);
    rig.advance(secs(20));
    assert_eq!(
        rig.view().run.telemetry.elapsed_s,
        view.run.telemetry.elapsed_s
    );
    assert!(rig.moving_writes_since(before).is_empty());
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 1200);
    assert!(rig.view().run.telemetry.elapsed_s > view.run.telemetry.elapsed_s);
}

#[test]
fn a_belt_that_stopped_meanwhile_is_not_started_again() {
    let mut rig = forty_seconds_in();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    rig.advance(secs(10));
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(20));
    assert!(rig.view().notices.reconnect.visible);
    assert!(rig.moving_writes_since(before).is_empty());
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
}

#[test]
fn a_run_ended_during_a_dropout_sends_nothing_when_the_link_is_back() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    rig.ui(UiIntent::EndRunAndSave);
    assert_eq!(rig.view().run.mode, RunMode::None);
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(40));
    assert!(rig.moving_writes_since(before).is_empty());
}

/// The belt was set on the treadmill with no run open: nothing of it is the app's to resume.
#[test]
fn without_a_run_nothing_is_sent_after_a_dropout() {
    let mut rig = Rig::connected();
    rig.start_belt();
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(500)));
    rig.advance(secs(20));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(20)));
    rig.advance(secs(5));
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(40));
    assert!(rig.moving_writes_since(before).is_empty());
    assert!(rig.view().notices.toasts.is_empty());
}

#[test]
fn a_dropout_while_the_belt_stands_does_not_start_the_clock() {
    let mut rig = workout_on(SimConfig::full_control(), "1:00@8kmh");
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(20));
    let view = rig.view();
    assert_eq!(view.run.telemetry.elapsed_s, 0);
    assert_eq!(view.run.phase, RunPhase::WaitingForBelt);
    assert!(!view.run.can_start, "nothing can be sent");
}

#[test]
fn during_a_run_the_treadmill_is_tried_every_three_seconds_for_as_long_as_it_takes() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(300));
    let before = connects(&rig);
    rig.advance(RUN_RECONNECT_DELAY * 10);
    let tries = connects(&rig) - before;
    assert!((9..=11).contains(&tries), "{tries}");
}

#[test]
fn a_reconnect_that_fails_half_way_is_tried_again() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    rig.fail_subscribes = true;
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(30));
    let view = rig.view();
    assert!(view.notices.link_lost.visible);
    assert!(!view.notices.command_failure.visible);
    rig.fail_subscribes = false;
    rig.advance(secs(10));
    let view = rig.view();
    assert!(!view.notices.link_lost.visible && !view.notices.reconnect.visible);
    assert_eq!(rig.sim_target(), 1000);
}

// --- the first connect --------------------------------------------------------------------

/// The simulator is picked and does not let anybody in.
fn refused() -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.device.link_blocked = true;
    rig.ui(UiIntent::ConnectSimulator);
    rig
}

#[test]
fn the_first_connect_is_tried_again_and_works_on_the_last_try() {
    let mut rig = refused();
    for _ in 2..CONNECT_TRIES {
        rig.advance(CONNECT_RETRY_DELAY);
    }
    let view = rig.view();
    assert_eq!(view.connection.simulator_status, DeviceStatus::Connecting);
    assert!(view.notices.toasts.is_empty());
    rig.device.link_blocked = false;
    rig.advance(CONNECT_RETRY_DELAY + secs(1));
    assert_eq!(
        rig.view().connection.simulator_status,
        DeviceStatus::InControl
    );
    assert_eq!(connects(&rig), usize::from(CONNECT_TRIES));
}

#[test]
fn the_first_connect_fails_after_the_last_try() {
    let mut rig = refused();
    rig.advance(secs(60));
    let view = rig.view();
    assert_eq!(view.connection.simulator_status, DeviceStatus::Failed);
    assert_eq!(connects(&rig), usize::from(CONNECT_TRIES));
    // The next connect has all its tries again.
    rig.ui(UiIntent::ConnectSimulator);
    rig.advance(secs(60));
    assert_eq!(connects(&rig), 2 * usize::from(CONNECT_TRIES));
}

#[test]
fn cancel_between_two_tries_ends_them() {
    let mut rig = refused();
    rig.advance(secs(1));
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    rig.advance(secs(60));
    assert_eq!(connects(&rig), 1);
    assert_eq!(
        rig.view().connection.simulator_status,
        DeviceStatus::Available
    );
}

// --- Start --------------------------------------------------------------------------------

#[test]
fn the_start_button_starts_the_belt_and_the_workout() {
    let mut rig = workout_on(
        quirky(Quirks {
            start_countdown: secs(3),
            ..Quirks::NONE
        }),
        "1:00@8kmh",
    );
    let view = rig.view().run;
    assert_eq!(view.phase, RunPhase::WaitingForBelt);
    assert!(view.can_start && !view.starting);
    rig.ui(UiIntent::StartBelt);
    assert!(rig.view().run.starting);
    rig.ui(UiIntent::StartBelt);
    rig.advance(secs(20));
    let view = rig.view().run;
    assert_eq!(view.phase, RunPhase::Running);
    assert!(!view.can_start && !view.starting);
    assert_eq!(rig.sim_target(), 800);
    let starts = rig
        .writes
        .iter()
        .filter(|r| **r == Request::StartOrResume)
        .count();
    assert_eq!(starts, 1, "a second tap sends nothing");
}

#[test]
fn a_refused_start_sends_the_user_to_the_treadmill() {
    let mut rig = workout_on(
        quirky(Quirks {
            refuse_start: true,
            ..Quirks::NONE
        }),
        "1:00@8kmh",
    );
    rig.ui(UiIntent::StartBelt);
    rig.advance(secs(5));
    let view = rig.view();
    assert!(!view.run.starting);
    assert!(
        view.notices
            .command_failure
            .message
            .contains("Press Start on the treadmill"),
        "{:?}",
        view.notices.command_failure
    );
    rig.start_belt();
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 800, "started there, the workout runs");
}

#[test]
fn a_belt_that_stands_after_start_gets_one_low_speed() {
    let mut rig = workout_on(
        quirky(Quirks {
            start_needs_speed: true,
            ..Quirks::NONE
        }),
        "1:00@8kmh",
    );
    rig.ui(UiIntent::StartBelt);
    rig.advance(secs(5));
    assert_eq!(rig.device.sim.state().speed, 0);
    rig.advance(secs(25));
    assert_eq!(rig.view().run.phase, RunPhase::Running);
    assert_eq!(rig.sim_target(), 800);
}

#[test]
fn start_can_be_pressed_again_after_a_while() {
    let mut rig = workout_on(
        quirky(Quirks {
            start_countdown: secs(600),
            ..Quirks::NONE
        }),
        "1:00@8kmh",
    );
    rig.ui(UiIntent::StartBelt);
    rig.advance(START_WAIT - TICK);
    assert!(rig.view().run.starting);
    rig.advance(TICK);
    assert!(!rig.view().run.starting);
}

#[test]
fn start_is_not_taken_outside_the_screen_that_waits() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartBelt);
    assert!(!rig.writes.contains(&Request::StartOrResume), "no run");
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::StartBelt);
    assert!(rig.writes_since(before).is_empty(), "the belt runs");
    rig.ui(UiIntent::Stop);
    rig.ui(UiIntent::StartBelt);
    rig.advance(secs(40));
    assert!(
        !rig.writes_since(before).contains(&Request::StartOrResume),
        "stopping"
    );
}

#[test]
fn stop_right_after_start_wins() {
    let mut rig = workout_on(
        quirky(Quirks {
            start_countdown: secs(3),
            start_needs_speed: true,
            ..Quirks::NONE
        }),
        "1:00@8kmh",
    );
    rig.ui(UiIntent::StartBelt);
    rig.advance(secs(1));
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    assert!(rig.stopped_by_app(before));
    assert!(rig.moving_writes_since(before).is_empty());
    assert_eq!(rig.device.sim.state().speed, 0);
}

// --- everything at once -------------------------------------------------------------------

/// Silent, in tenths of a mile per hour, every target echoed twice, an extra octet everywhere,
/// a countdown, speed only after Start: the workout runs from the app's Start to its end.
#[test]
fn a_whole_workout_on_a_machine_with_every_quirk() {
    let mut rig = workout_on(
        quirky(Quirks {
            silence: Silence::Always,
            speed_needs_start: true,
            start_countdown: Duration::from_millis(3400),
            echo_targets: true,
            tenth_mph: true,
            extra_octet: true,
            ..Quirks::NONE
        }),
        "1:00@8kmh + 1:00@12kmh + 1:00@6kmh",
    );
    rig.ui(UiIntent::StartBelt);
    for speed in [800_u16, 1200, 600] {
        rig.advance(secs(45));
        let target = rig.sim_target();
        assert!(target.abs_diff(speed) <= 16, "{target} for {speed}");
        rig.advance(secs(15));
    }
    rig.advance(secs(60));
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert!(!view.notices.command_failure.visible);
    assert_eq!(connects(&rig), 1, "never dropped");
}
