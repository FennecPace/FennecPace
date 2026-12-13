//! The deck after a run: when a run ends the belt controller sets the incline level again,
//! after the Stop. Every way a run ends goes through the same Stop, so these tests name the
//! ways; the order on the wire and the machine cases are tested in the core.
//!
//! A Stop held while the link was down leaves the deck as it is. Once it was carried out the
//! reconnect sheet offers to set the deck level, outside the run that it ended.

use std::time::Duration;

use fennecpace_core::control::belt::Effect;
use fennecpace_core::units::Incline;
use fennecpace_ftms::codec::control_point::{Request, StopKind};
use fennecpace_ftms::session::CommandOutcome;
use fennecpace_sim::{BeltState, SimConfig};

use super::{Rig, no_machine_stop, running_free, running_free_on, secs};
use crate::model::settings::Settings;
use crate::model::view::{PendingWrite, ReconnectConfirm, RunMode, RunPhase, TargetKind};
use crate::model::{SimOp, UiIntent};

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

// --- after a Stop held during a link loss: offered, sent only on the user's tap ---------------

/// A free run at 10 km/h and 2 %, Stop held with the link down, the link back and the Stop
/// carried out. Returns the rig and the number of writes before the link came back.
fn stopped_by_a_held_stop() -> (Rig, usize) {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    for _ in 0..50 {
        rig.advance(Duration::from_millis(100));
        let view = rig.view();
        assert!(
            view.run.mode == RunMode::None || !view.notices.reconnect.visible,
            "no sheet while the run is being stopped"
        );
    }
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert_eq!(rig.writes_since(before), [Request::RequestControl, STOP]);
    (rig, before)
}

/// The sheet as it is shown for a deck at 2 %.
fn level_sheet() -> ReconnectConfirm {
    ReconnectConfirm {
        visible: true,
        stopped: true,
        deck_known: true,
        belt_incline: 20,
        writes: vec![PendingWrite {
            target: TargetKind::Incline,
            from: 20,
            to: 0,
        }],
        ..ReconnectConfirm::default()
    }
}

#[test]
fn held_stop_offers_to_level_the_deck_and_level_the_deck_sends_that_one_write() {
    let (mut rig, before) = stopped_by_a_held_stop();
    // The run is over and saved before anything is asked; the sheet is up over its summary.
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert_eq!(rig.stored_runs.len(), 1);
    assert_eq!(view.notices.reconnect, level_sheet());
    // Left unanswered, nothing is sent.
    rig.advance(secs(60));
    assert_eq!(rig.writes_since(before), [Request::RequestControl, STOP]);
    assert_eq!(rig.device.sim.state().incline, 20);
    assert_eq!(rig.view().notices.reconnect, level_sheet());

    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(20));
    assert_eq!(
        rig.writes_since(before),
        [Request::RequestControl, STOP, LEVEL]
    );
    assert_eq!(rig.device.sim.state().incline, 0);
    let view = rig.view();
    assert!(!view.notices.reconnect.visible);
    assert!(view.run.finished.visible, "the summary is still there");
    assert!(!view.notices.command_failure.visible);
    // A second tap, should one arrive, has nothing to answer.
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(20));
    assert_eq!(rig.writes_since(before).len(), 3);
}

#[test]
fn leave_the_deck_as_it_is_sends_nothing_and_answers_the_reconnect() {
    let (mut rig, before) = stopped_by_a_held_stop();
    rig.ui(UiIntent::KeepBeltAsIs);
    rig.advance(secs(30));
    assert_eq!(rig.writes_since(before), [Request::RequestControl, STOP]);
    assert_eq!(rig.device.sim.state().target_incline, 20);
    assert!(!rig.view().notices.reconnect.visible);
    // The reconnect was confirmed by that answer: the next run asks nothing again.
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::StartFreeRun);
    assert_eq!(rig.view().run.mode, RunMode::Free);
    assert!(!rig.view().notices.reconnect.visible);
}

#[test]
fn level_sheet_does_not_hold_back_the_summary() {
    let (mut rig, before) = stopped_by_a_held_stop();
    // Finish closes the summary whether the sheet was answered or not; the sheet stays.
    rig.ui(UiIntent::FinishRun);
    let view = rig.view();
    assert!(!view.run.finished.visible);
    assert_eq!(view.history.runs.len(), 1);
    assert_eq!(view.notices.reconnect, level_sheet());
    assert_eq!(rig.writes_since(before), [Request::RequestControl, STOP]);
}

#[test]
fn level_sheet_waits_until_the_belt_is_stopped_on_a_machine_without_its_own_stop() {
    let mut rig = running_free_on(no_machine_stop());
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    // The app ramps down to the machine minimum. The belt still runs: the run screen stays,
    // with Stop on it, and no sheet.
    for _ in 0..80 {
        rig.advance(Duration::from_millis(500));
        assert!(!rig.view().notices.reconnect.visible);
    }
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
    assert_eq!(rig.view().run.mode, RunMode::Free);
    // The user stops the belt on the console: the run ends, and now the sheet is offered.
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    rig.advance(secs(20));
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert_eq!(rig.view().notices.reconnect, level_sheet());
    assert!(
        !rig.writes_since(before)
            .iter()
            .any(|request| matches!(request, Request::SetTargetInclination(_)))
    );
    rig.ui(UiIntent::SendAndResume);
    assert_eq!(rig.writes_since(before).last(), Some(&LEVEL));
}

#[test]
fn level_sheet_goes_when_the_belt_is_started_on_the_console() {
    let (mut rig, before) = stopped_by_a_held_stop();
    assert!(rig.view().notices.reconnect.visible);
    rig.ui(UiIntent::Sim(SimOp::StartBelt));
    rig.advance(secs(5));
    assert!(!rig.view().notices.reconnect.visible);
    // A tap that was already on its way changes nothing: no sheet, no answer.
    rig.ui(UiIntent::SendAndResume);
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    rig.advance(secs(20));
    assert!(!rig.view().notices.reconnect.visible);
    assert_eq!(rig.writes_since(before), [Request::RequestControl, STOP]);
    assert_eq!(rig.device.sim.state().target_incline, 20);
}

#[test]
fn level_sheet_is_not_shown_for_a_deck_that_is_level() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(10));
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert!(!rig.view().notices.reconnect.visible);
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(10));
    assert_eq!(rig.writes_since(before), [Request::RequestControl, STOP]);
}
