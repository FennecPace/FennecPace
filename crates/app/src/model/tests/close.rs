//! Closing the window: at once without a run, and during a run only after the run was ended
//! the way the Stop button ends it (see "Closing the window" in the model's documentation).

use std::time::Duration;

use fennecpace_ftms::codec::control_point::{Request, StopKind};
use fennecpace_sim::{BeltState, SimConfig};

use super::{Rig, no_machine_stop, running_free, running_free_on, secs};
use crate::model::settings::Settings;
use crate::model::view::{CloseAsk, RunMode, View};
use crate::model::{
    CLOSE_WAIT_MARGIN, CloseOutcome, Input, LEAVE_HURRY, LEAVE_WAIT, SimOp, UiIntent,
};

const STOP: Request = Request::StopOrPause(StopKind::Stop);

/// Advances in 100 ms steps until the window may close, at most `limit`. Asserts in every step
/// before that the window is open with the run (and so its Stop button) on screen. Returns the
/// last view before the close.
fn advance_until_quit(rig: &mut Rig, limit: Duration) -> View {
    let mut last = rig.view();
    let mut left = limit;
    while !rig.view().quit {
        assert!(!left.is_zero(), "the window did not close within {limit:?}");
        last = rig.view();
        assert_ne!(last.run.mode, RunMode::None, "the run screen stays");
        assert!(last.notices.close.stopping, "it says that it is stopping");
        assert!(!last.notices.close.visible);
        rig.advance(Duration::from_millis(100));
        left = left.saturating_sub(Duration::from_millis(100));
    }
    last
}

fn speed_writes(writes: &[Request]) -> Vec<u16> {
    writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .collect()
}

#[test]
fn close_with_no_run_closes_at_once() {
    // Not connected at all.
    let mut rig = Rig::new(SimConfig::full_control());
    assert!(!rig.view().quit);
    rig.ui(UiIntent::CloseRequested);
    assert!(rig.view().quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::NoRun));

    // Connected, belt running on the console, no run open: nothing is asked or sent.
    let mut rig = Rig::connected();
    rig.start_belt();
    let before = rig.write_count();
    rig.ui(UiIntent::CloseRequested);
    let view = rig.view();
    assert!(view.quit);
    assert!(!view.notices.close.visible);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::NoRun));
    assert_eq!(rig.writes_since(before), &[]);
}

#[test]
fn close_during_a_run_asks_and_cancel_returns_to_the_run_unchanged() {
    let mut rig = running_free();
    let before = rig.write_count();
    let history = rig.view().history.runs.len();
    rig.ui(UiIntent::CloseRequested);
    let view = rig.view();
    assert!(!view.quit, "not closed");
    assert!(view.notices.close.visible);
    assert_eq!(view.notices.close.ask, CloseAsk::StopAndQuit);
    assert!(!view.notices.close.stopping);
    // However long the sheet stays open, nothing is sent and nothing closes.
    rig.advance(secs(30));
    assert!(!rig.view().quit);
    assert_eq!(rig.writes_since(before), &[]);

    rig.ui(UiIntent::CancelClose);
    let view = rig.view();
    assert!(!view.notices.close.visible);
    assert!(!view.quit);
    assert_eq!(rig.app.close_outcome(), None);
    assert_eq!(view.run.mode, RunMode::Free);
    assert_eq!(view.history.runs.len(), history);
    assert_eq!(rig.sim_target(), 1000);
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
    assert_eq!(rig.writes_since(before), &[]);
    // The run goes on as before.
    rig.ui(UiIntent::RequestSpeed(1100));
    rig.advance(secs(10));
    assert_eq!(rig.sim_target(), 1100);
    // A confirmation without an open sheet does nothing.
    rig.ui(UiIntent::ConfirmClose);
    rig.advance(secs(5));
    assert_eq!(rig.view().run.mode, RunMode::Free);
    assert_eq!(rig.sim_target(), 1100);
}

#[test]
fn close_confirmed_in_a_free_run_ramps_down_stops_saves_and_only_then_closes() {
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    assert!(!rig.view().quit);
    advance_until_quit(&mut rig, secs(60));

    // Exactly what the Stop button does: gentle ramp to walking pace, then the machine's Stop,
    // and after it the deck is set level (the run was at 2 %).
    let mut expected: Vec<Request> = (400..=900)
        .rev()
        .step_by(100)
        .map(Request::SetTargetSpeed)
        .collect();
    expected.push(STOP);
    expected.push(Request::SetTargetInclination(0));
    assert_eq!(rig.writes_since(before), expected.as_slice());
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert_eq!(view.history.runs.len(), 1, "the run is saved");
    assert_eq!(view.history.runs[0].name, "Free run");
}

#[test]
fn close_confirmed_matches_the_stop_button_write_for_write() {
    let mut by_button = running_free();
    let from = by_button.write_count();
    by_button.ui(UiIntent::Stop);
    by_button.advance(secs(60));

    let mut by_close = running_free();
    assert_eq!(by_close.write_count(), from);
    by_close.ui(UiIntent::CloseRequested);
    by_close.ui(UiIntent::ConfirmClose);
    by_close.advance(secs(60));

    assert_eq!(by_close.writes_since(from), by_button.writes_since(from));
    assert_eq!(
        by_close.view().history.runs.len(),
        by_button.view().history.runs.len()
    );
}

#[test]
fn close_confirmed_without_machine_stop_ramps_to_the_minimum_and_then_closes() {
    let mut rig = running_free_on(no_machine_stop());
    let before = rig.write_count();
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    let last = advance_until_quit(&mut rig, secs(120));

    let writes = rig.writes_since(before);
    // Gentle ramp, the Stop the machine refuses, then on down to the machine minimum.
    assert_eq!(writes.iter().filter(|r| **r == STOP).count(), 1);
    let speeds = speed_writes(writes);
    assert!(
        speeds.windows(2).all(|pair| pair[1] < pair[0]),
        "{speeds:?}"
    );
    assert_eq!(speeds.first(), Some(&900));
    assert_eq!(speeds.last(), Some(&100));
    // The window stayed open until the ramp was through, with the console notice up.
    assert_eq!(rig.sim_target(), 100);
    assert_eq!(last.notices.command_failure.title, "Stop on the console");
    // The belt still moves, at the minimum: that is recorded as the final state.
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::SlowedOnly));
    assert_eq!(rig.view().history.runs.len(), 1);
}

#[test]
fn close_sheet_says_when_the_machine_can_only_be_slowed() {
    let mut rig = running_free_on(no_machine_stop());
    rig.ui(UiIntent::CloseRequested);
    // Not known yet: the app has not asked this machine to stop.
    assert!(!rig.view().notices.close.slows_only);
    rig.ui(UiIntent::CancelClose);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(60));
    assert_eq!(rig.view().run.mode, RunMode::Free, "belt at the minimum");
    rig.ui(UiIntent::CloseRequested);
    let close = rig.view().notices.close;
    assert!(close.visible && close.slows_only);
    assert_eq!(close.ask, CloseAsk::StopAndQuit);
    // Confirming does all that is left to do, and closes.
    rig.ui(UiIntent::ConfirmClose);
    rig.advance(secs(10));
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::SlowedOnly));
}

#[test]
fn close_during_the_workout_start_sheet() {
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
    assert!(rig.view().notices.start_confirm.visible);
    let before = rig.write_count();

    rig.ui(UiIntent::CloseRequested);
    let view = rig.view();
    assert!(view.notices.close.visible, "asked, with the sheet open");
    assert!(!view.quit);
    assert_eq!(view.run.mode, RunMode::Workout);
    // Cancel leaves the start sheet as it was.
    rig.ui(UiIntent::CancelClose);
    assert!(rig.view().notices.start_confirm.visible);
    assert_eq!(rig.writes_since(before), &[]);

    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    advance_until_quit(&mut rig, secs(30));
    // The belt ran from the console; it is stopped, and no workout target was ever sent.
    assert_eq!(rig.writes_since(before), &[STOP]);
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
}

#[test]
fn close_during_a_running_workout_ends_it_as_stop_would() {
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
    rig.advance(secs(40));
    // Paused, too.
    rig.ui(UiIntent::Pause);
    rig.advance(secs(2));
    let before = rig.write_count();
    rig.ui(UiIntent::CloseRequested);
    assert!(rig.view().notices.close.visible);
    rig.ui(UiIntent::ConfirmClose);
    advance_until_quit(&mut rig, secs(90));
    assert!(rig.stopped_by_app(before));
    assert!(!rig.writes_since(before).contains(&Request::StartOrResume));
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    let view = rig.view();
    assert_eq!(view.history.runs.len(), 1);
    assert_ne!(view.history.runs[0].name, "Free run");
}

#[test]
fn close_during_the_reconnect_sheet_stops_without_the_reconnect_confirmation() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    // Somebody changes the speed meanwhile, so the run does not carry on by itself.
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(2));
    assert!(rig.view().notices.reconnect.visible);
    let before = rig.write_count();
    rig.ui(UiIntent::CloseRequested);
    assert!(rig.view().notices.close.visible);
    assert_eq!(rig.view().notices.close.ask, CloseAsk::StopAndQuit);
    rig.ui(UiIntent::ConfirmClose);
    advance_until_quit(&mut rig, secs(30));
    assert_eq!(rig.writes_since(before), &[STOP]);
    assert!(rig.moving_writes_since(before).is_empty());
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
    assert_eq!(rig.view().history.runs.len(), 1);
}

#[test]
fn close_with_the_link_down_needs_two_confirmations_and_writes_nothing() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    let before = rig.write_count();

    rig.ui(UiIntent::CloseRequested);
    let close = rig.view().notices.close;
    assert!(close.visible && close.link_down);
    assert_eq!(close.ask, CloseAsk::NothingSent, "the sheet says so");
    // Asking again does not count as an answer.
    rig.ui(UiIntent::CloseRequested);
    assert_eq!(rig.view().notices.close.ask, CloseAsk::NothingSent);

    rig.ui(UiIntent::ConfirmClose);
    let view = rig.view();
    assert!(!view.quit, "one confirmation is not enough");
    assert_eq!(view.notices.close.ask, CloseAsk::QuitAnyway);
    assert_eq!(view.run.mode, RunMode::Free);
    rig.advance(secs(20));
    assert!(!rig.view().quit, "and waiting is not a confirmation");
    // The second step can still be cancelled; then both are needed again.
    rig.ui(UiIntent::CancelClose);
    assert!(!rig.view().notices.close.visible);
    rig.ui(UiIntent::CloseRequested);
    assert_eq!(rig.view().notices.close.ask, CloseAsk::NothingSent);
    rig.ui(UiIntent::ConfirmClose);
    assert!(!rig.view().quit);

    rig.ui(UiIntent::ConfirmClose);
    let view = rig.view();
    assert!(view.quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::NothingSent));
    assert_eq!(view.history.runs.len(), 1, "the run is saved");
    assert_eq!(rig.writes_since(before), &[], "nothing was written");
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
}

#[test]
fn close_on_a_machine_the_app_cannot_stop_or_slow_needs_two_confirmations() {
    let mut rig = Rig::new(SimConfig::data_only());
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.advance(secs(5));
    rig.ui(UiIntent::CloseRequested);
    let close = rig.view().notices.close;
    assert_eq!(close.ask, CloseAsk::NothingSent);
    assert!(
        !close.link_down,
        "the link is fine; the machine takes nothing"
    );
    rig.ui(UiIntent::ConfirmClose);
    assert!(!rig.view().quit);
    rig.ui(UiIntent::ConfirmClose);
    assert!(rig.view().quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::NothingSent));
    assert_eq!(rig.writes, vec![]);
}

#[test]
fn link_returning_while_the_close_sheet_is_open_makes_it_a_normal_close_again() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    assert_eq!(rig.view().notices.close.ask, CloseAsk::QuitAnyway);
    // Somebody changes the speed meanwhile, so the run does not carry on by itself.
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(2));
    // The belt can be reached: the next confirmation stops it instead of leaving it.
    assert_eq!(rig.view().notices.close.ask, CloseAsk::StopAndQuit);
    let before = rig.write_count();
    rig.ui(UiIntent::ConfirmClose);
    // Before the reconnect confirmation there is no gentle ramp: the machine's Stop at once.
    rig.advance(secs(5));
    assert!(rig.view().quit);
    assert_eq!(rig.writes_since(before), &[STOP]);
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
}

#[test]
fn second_close_request_during_the_stop_sequence_does_not_skip_it() {
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    rig.advance(secs(3));
    for _ in 0..3 {
        rig.ui(UiIntent::CloseRequested);
        rig.ui(UiIntent::ConfirmClose);
        rig.ui(UiIntent::CancelClose);
        let view = rig.view();
        assert!(!view.quit);
        assert!(view.notices.close.stopping, "still stopping; not cancelled");
        assert_eq!(view.run.mode, RunMode::Free);
        rig.advance(secs(1));
    }
    assert!(!rig.stopped_by_app(before), "the ramp was not cut short");
    advance_until_quit(&mut rig, secs(60));
    // The whole gentle ramp ran, step by step, before the Stop; the deck is set level after it.
    let mut expected: Vec<Request> = (400..=900)
        .rev()
        .step_by(100)
        .map(Request::SetTargetSpeed)
        .collect();
    expected.push(STOP);
    expected.push(Request::SetTargetInclination(0));
    assert_eq!(rig.writes_since(before), expected.as_slice());
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
}

#[test]
fn close_after_stop_was_already_held_does_not_cut_the_ramp_short() {
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(3));
    rig.ui(UiIntent::CloseRequested);
    assert!(rig.view().notices.close.visible);
    rig.ui(UiIntent::ConfirmClose);
    assert!(!rig.stopped_by_app(before));
    advance_until_quit(&mut rig, secs(60));
    assert_eq!(speed_writes(rig.writes_since(before)).last(), Some(&400));
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
}

#[test]
fn link_drop_during_the_close_stop_sequence_asks_again_and_the_latched_stop_finishes_it() {
    let mut rig = running_free();
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    rig.advance(secs(3));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(2));
    let view = rig.view();
    assert!(!view.quit);
    assert!(view.notices.close.visible && view.notices.close.link_down);
    assert_eq!(view.notices.close.ask, CloseAsk::QuitAnyway);
    assert!(view.run.stop_latched, "the Stop waits for the link");
    rig.advance(secs(30));
    assert!(!rig.view().quit);

    // The link returns within the minute: the latched Stop is carried out and the confirmed
    // close goes through.
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(5));
    assert!(rig.stopped_by_app(before));
    assert!(rig.moving_writes_since(before).is_empty());
    assert!(rig.view().quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
    assert_eq!(rig.view().history.runs.len(), 1);
}

#[test]
fn close_interrupted_for_longer_than_the_latch_never_closes_by_itself_and_asks_anew() {
    let mut rig = running_free();
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    rig.advance(secs(3));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    // Far beyond the latch and any wait: without a link the window does not close by itself,
    // and the run stays so that the sheet can ask.
    rig.advance(secs(600));
    let view = rig.view();
    assert!(!view.quit);
    assert_eq!(view.run.mode, RunMode::Free);
    assert!(!view.run.stop_latched, "the held Stop has expired");
    assert_eq!(view.notices.close.ask, CloseAsk::NothingSent, "asked anew");

    // The link returns: nothing is sent by itself any more.
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(10));
    assert_eq!(rig.writes_since(before), &[Request::RequestControl]);
    assert!(!rig.view().quit);
    assert_eq!(rig.view().notices.close.ask, CloseAsk::StopAndQuit);
    // Confirming now is a fresh Stop.
    rig.ui(UiIntent::ConfirmClose);
    rig.advance(secs(5));
    assert!(rig.stopped_by_app(before));
    assert!(rig.view().quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
}

#[test]
fn link_drop_during_the_close_stop_sequence_can_be_quit_with_one_more_confirmation() {
    let mut rig = running_free();
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    rig.advance(secs(3));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(2));
    assert!(!rig.view().quit);
    rig.ui(UiIntent::ConfirmClose);
    assert!(rig.view().quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::NothingSent));
    assert_eq!(rig.view().history.runs.len(), 1);
}

/// A run whose stop sequence cannot write anything: the machine has no Stop, and after a
/// reconnect it has not reported its belt speed, so no speed may be written either. Time
/// moves for the model only. Returns the rig and the time passed since the Stop was latched.
fn stop_that_cannot_write() -> (Rig, Duration) {
    let mut rig = running_free_on(no_machine_stop());
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    assert!(rig.view().run.stop_latched);
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    // The wait for the first report passes; the blind Stop is refused by this machine.
    for _ in 0..3 {
        rig.tick_model(secs(1));
    }
    assert_eq!(rig.writes.last(), Some(&STOP));
    assert_eq!(rig.view().run.mode, RunMode::Free, "the run is not over");
    (rig, secs(3))
}

#[test]
fn close_wait_ends_when_a_stop_that_can_write_nothing_expires() {
    let (mut rig, mut since_latch) = stop_that_cannot_write();
    let before = rig.write_count();
    rig.ui(UiIntent::CloseRequested);
    assert_eq!(rig.view().notices.close.ask, CloseAsk::StopAndQuit);
    rig.ui(UiIntent::ConfirmClose);
    assert!(rig.view().notices.close.stopping);

    let tick = Duration::from_millis(100);
    while since_latch + tick < secs(60) {
        rig.tick_model(tick);
        since_latch += tick;
        assert!(
            !rig.view().quit,
            "closed early, {since_latch:?} after the Stop"
        );
    }
    // One minute after the Stop was held it is dropped. The window closes, the run is saved,
    // and the record says that the belt was not stopped.
    rig.tick_model(tick);
    assert!(rig.view().quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::TimedOut));
    assert_eq!(rig.view().history.runs.len(), 1);
    assert_eq!(rig.view().run.mode, RunMode::None);
    // No speed was written on a guess while it waited.
    assert_eq!(rig.writes_since(before), &[]);
}

#[test]
fn close_wait_is_bounded_by_the_margin_plus_the_ramp_time() {
    let mut rig = running_free();
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    // The belt runs at 10.00 km/h: the configured ramp needs this long down to zero.
    let settings = rig.app.settings();
    let ramp = 1000_u64.div_ceil(u64::from(settings.ramp_rate));
    let limit = CLOSE_WAIT_MARGIN + secs(ramp);
    // Time jumps for the model while the machine stands still, so the stop cannot finish.
    // One millisecond short of the limit the window is still open.
    rig.tick_model(limit - Duration::from_millis(1));
    assert!(!rig.view().quit);
    assert!(rig.view().notices.close.stopping);
    // At the limit it closes, saved, with the final state on record.
    rig.tick_model(Duration::from_millis(1));
    assert!(rig.view().quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::TimedOut));
    assert_eq!(rig.view().history.runs.len(), 1);
    assert_eq!(rig.view().run.mode, RunMode::None);
}

#[test]
fn duration_max_tick_while_closing_ends_the_wait_without_a_burst() {
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::ConfirmClose);
    rig.advance(secs(2));
    let sent = rig.writes_since(before).len();
    rig.input(Input::Tick {
        elapsed: Duration::MAX,
        now: fennecpace_core::session::UnixMillis(u64::MAX),
    });
    // All of time passed at once: the wait is over, and at most one ramp step went out.
    assert!(rig.view().quit);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::TimedOut));
    assert!(rig.writes_since(before).len() <= sent + 1);
    assert_eq!(rig.view().history.runs.len(), 1);
    // Further inputs change nothing.
    rig.ui(UiIntent::CloseRequested);
    rig.ui(UiIntent::CancelClose);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::TimedOut));
}

#[test]
fn run_ending_another_way_while_the_sheet_is_open_drops_the_sheet() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::CloseRequested);
    assert!(rig.view().notices.close.visible);
    rig.ui(UiIntent::EndRunAndSave);
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert!(!view.quit, "ending the run is not a confirmation to quit");
    // With no run left, closing needs no question.
    rig.ui(UiIntent::CloseRequested);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::NoRun));
}

/// Leaves unattended and advances until the app may close; the time that took.
fn leave(rig: &mut Rig) -> Duration {
    rig.ui(UiIntent::LeaveUnattended);
    let mut waited = Duration::ZERO;
    while rig.app.close_outcome().is_none() {
        assert!(waited <= LEAVE_WAIT, "longer than the bound");
        assert!(!rig.view().notices.close.visible, "nobody is asked");
        rig.advance(Duration::from_millis(100));
        waited += Duration::from_millis(100);
    }
    waited
}

#[test]
fn leaving_without_a_run_closes_at_once_and_sends_nothing() {
    let mut rig = Rig::connected();
    rig.start_belt();
    let before = rig.write_count();
    assert_eq!(leave(&mut rig), Duration::ZERO);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::NoRun));
    assert_eq!(rig.writes_since(before), &[]);
}

#[test]
fn leaving_during_a_run_matches_the_stop_button_write_for_write() {
    let mut by_button = running_free();
    let from = by_button.write_count();
    by_button.ui(UiIntent::Stop);
    by_button.advance(secs(60));

    let mut rig = running_free();
    let before = rig.write_count();
    assert!(leave(&mut rig) < LEAVE_HURRY);
    assert_eq!(rig.writes_since(before), by_button.writes_since(from));
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
    assert_eq!(rig.view().history.runs.len(), 1, "the run is saved");
}

#[test]
fn leaving_with_a_slow_ramp_skips_the_rest_of_it_in_time() {
    let mut settings = super::rig_settings();
    settings.ramp_rate = 20;
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(90));
    assert_eq!(rig.sim_target(), 1000);
    let before = rig.write_count();
    let waited = leave(&mut rig);
    assert!(waited >= LEAVE_HURRY && waited < LEAVE_WAIT, "{waited:?}");
    let writes = rig.writes_since(before);
    assert!(writes.contains(&STOP));
    let speeds = speed_writes(writes);
    assert!(
        speeds.is_sorted_by(|a, b| a > b),
        "only ever slower: {speeds:?}"
    );
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
}

#[test]
fn leaving_does_not_cut_short_a_stop_under_way() {
    let mut rig = running_free();
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(2));
    assert!(!rig.writes_since(before).contains(&STOP));
    rig.ui(UiIntent::LeaveUnattended);
    assert!(
        !rig.writes_since(before).contains(&STOP),
        "the ramp goes on"
    );
    leave(&mut rig);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
}

#[test]
fn leaving_with_the_link_down_waits_its_time_then_closes_with_the_run_saved() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    let before = rig.write_count();
    assert_eq!(leave(&mut rig), LEAVE_WAIT);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::NothingSent));
    assert_eq!(rig.writes_since(before), &[]);
    assert_eq!(rig.view().history.runs.len(), 1);
}

#[test]
fn leaving_stops_the_belt_when_the_link_returns_within_the_wait() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    let before = rig.write_count();
    rig.ui(UiIntent::LeaveUnattended);
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    leave(&mut rig);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
    assert!(rig.writes_since(before).contains(&STOP));
    assert!(rig.moving_writes_since(before).is_empty());
}

#[test]
fn leaving_with_the_close_sheet_open_does_not_wait_for_an_answer() {
    let mut rig = running_free();
    rig.ui(UiIntent::CloseRequested);
    assert!(rig.view().notices.close.visible);
    leave(&mut rig);
    assert_eq!(rig.app.close_outcome(), Some(CloseOutcome::BeltStopped));
}

#[test]
fn leaving_a_machine_that_takes_no_stop_slows_it_as_far_as_it_goes() {
    let mut rig = running_free_on(no_machine_stop());
    let before = rig.write_count();
    leave(&mut rig);
    assert!(matches!(
        rig.app.close_outcome(),
        Some(CloseOutcome::SlowedOnly | CloseOutcome::TimedOut)
    ));
    let speeds = speed_writes(rig.writes_since(before));
    assert!(!speeds.is_empty() && speeds.is_sorted_by(|a, b| a > b));
}
