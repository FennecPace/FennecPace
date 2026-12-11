//! The deck after a run: when a run ends the belt controller sets the incline level again,
//! after the Stop. Every way a run ends goes through the same Stop, so these tests name the
//! ways; the order on the wire and the machine cases are tested in the core.

use std::time::Duration;

use fennecpace_core::control::belt::Effect;
use fennecpace_core::units::Incline;
use fennecpace_ftms::codec::control_point::{Request, StopKind};
use fennecpace_ftms::session::CommandOutcome;
use fennecpace_sim::{BeltState, SimConfig};

use super::{Rig, running_free, secs};
use crate::model::UiIntent;
use crate::model::settings::Settings;
use crate::model::view::{RunMode, RunPhase};

const STOP: Request = Request::StopOrPause(StopKind::Stop);
const LEVEL: Request = Request::SetTargetInclination(0);

/// The Stop and what was written after it.
fn from_the_stop(writes: &[Request]) -> &[Request] {
    let stop = writes.iter().position(|request| *request == STOP);
    writes.get(stop.unwrap_or(writes.len())..).unwrap_or(&[])
}

#[test]
fn stop_held_sets_the_deck_level_after_the_stop() {
    // A free run at 10 km/h and 2 %.
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    assert_eq!(from_the_stop(rig.writes_since(before)), [STOP, LEVEL]);
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.device.sim.state().incline, 0);
    let view = rig.view();
    assert!(view.run.finished.visible, "the summary is up");
    assert!(!view.notices.command_failure.visible);
}

#[test]
fn finished_workout_sets_the_deck_level_after_its_stop() {
    let settings = Settings {
        cap_speed: 1800,
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(30));
    // The plan has no incline of its own; the runner sets 2 %.
    rig.ui(UiIntent::RequestIncline(20));
    let before = rig.write_count();
    rig.advance_by(secs(2 * 60 * 60), Duration::from_millis(500));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None, "finished and stopped");
    assert!(view.run.finished.workout);
    let writes = rig.writes_since(before);
    assert_eq!(writes.first(), Some(&Request::SetTargetInclination(20)));
    assert_eq!(from_the_stop(writes), [STOP, LEVEL]);
    assert_eq!(rig.device.sim.state().incline, 0);
}

#[test]
fn discarded_run_was_levelled_at_its_stop_and_discard_writes_nothing() {
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    assert!(rig.view().run.finished.visible);
    assert_eq!(from_the_stop(rig.writes_since(before)), [STOP, LEVEL]);
    let before = rig.write_count();
    rig.ui(UiIntent::DiscardRun);
    rig.advance(secs(20));
    assert!(rig.stored_runs.is_empty(), "the run is gone");
    assert_eq!(rig.writes_since(before), &[]);
    assert_eq!(rig.device.sim.state().target_incline, 0);
}

#[test]
fn pause_keeps_the_incline() {
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::Pause);
    rig.advance(secs(30));
    assert_eq!(rig.view().run.phase, RunPhase::Paused);
    assert_eq!(
        rig.writes_since(before),
        [Request::StopOrPause(StopKind::Pause)]
    );
    assert_eq!(rig.device.sim.state().target_incline, 20);
    assert_eq!(rig.device.sim.state().incline, 20);
}

#[test]
fn levelling_after_the_end_is_not_part_of_the_saved_run() {
    let mut rig = running_free();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    // The deck is down, and the saved run still ends on the incline it was run at.
    assert_eq!(rig.device.sim.state().incline, 0);
    assert_eq!(rig.stored_runs.len(), 1);
    let run = &rig.stored_runs[0];
    let at_two_percent = Some(Incline::from_deci_percent(20));
    assert_eq!(
        run.samples.last().map(|sample| sample.incline),
        Some(at_two_percent)
    );
    assert_eq!(run.info.max_incline, at_two_percent);
    let detail = rig.view().run.finished.detail;
    assert_eq!(detail.max_incline, 20);
    // Nothing is added to it while the deck moves or afterwards.
    let samples = run.samples.len();
    rig.advance(secs(30));
    assert_eq!(rig.stored_runs[0].samples.len(), samples);
}

#[test]
fn refused_levelling_is_no_error_on_screen_and_the_summary_stays() {
    let mut rig = running_free();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    let shown = rig.view();
    assert!(shown.run.finished.visible);
    rig.app.effect(Effect::LevelFailed {
        incline: Incline::ZERO,
        outcome: CommandOutcome::OperationFailed,
    });
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert!(!view.notices.command_failure.visible);
    assert_eq!(view.notices.toasts, shown.notices.toasts);
    assert_eq!(view.notices.recent, shown.notices.recent);
    assert_eq!(view.run, shown.run);
}
