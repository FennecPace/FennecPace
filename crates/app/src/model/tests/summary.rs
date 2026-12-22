//! The end of a run: Stop, the ramp-down with the run screen still up, the summary once the
//! belt stands, and Finish or Discard. The run is saved when the belt stands, so nothing is
//! lost if the app goes away on the summary.

use fennecpace_sim::{BeltState, SimConfig};

use super::{Rig, no_machine_stop, running_free, running_free_on, secs};
use crate::model::view::{RunMode, ToastTone};
use crate::model::{Command, Input, SettingKey, SimOp, UiIntent};
use crate::run_export::RunFormat;

fn saves(rig: &Rig) -> usize {
    rig.commands
        .iter()
        .filter(|c| matches!(c, Command::SaveRun(_)))
        .count()
}

/// A free run at 10 km/h that was stopped and whose belt stands: the summary is up.
fn on_the_summary() -> Rig {
    let mut rig = running_free();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    assert!(rig.view().run.finished.visible);
    rig
}

#[test]
fn stop_keeps_the_run_screen_until_the_belt_stands_then_shows_the_summary() {
    let mut rig = running_free();
    let page = rig.view().nav;
    rig.ui(UiIntent::Stop);

    // Stopping: the run screen stays, says so, and shows the measured speed going down.
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::Free);
    assert!(run.stopping);
    assert!(!run.finished.visible);
    let before = run.telemetry.speed;
    rig.advance(secs(3));
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::Free);
    assert!(run.stopping);
    assert!(run.telemetry.live);
    assert!(
        run.telemetry.speed < before && run.telemetry.speed > 0,
        "the live speed on the way down: {} after {before}",
        run.telemetry.speed
    );
    assert_eq!(saves(&rig), 0, "not saved before the belt stands");

    // The belt stands: the summary, in place, with the run saved.
    rig.advance(secs(20));
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None, "no run is open any more");
    assert!(!view.run.stopping);
    assert!(view.run.finished.visible);
    assert!(!view.run.finished.workout);
    assert_eq!(view.nav, page, "no jump to another page");
    assert_eq!(saves(&rig), 1);
    assert_eq!(rig.stored_runs.len(), 1);
    let detail = &view.run.finished.detail;
    assert!(detail.distance_m > 0);
    assert!(detail.duration_s >= 30);
    assert!(detail.elapsed_s >= detail.duration_s);
    assert!(detail.max_speed >= 1000);
    assert!(!detail.chart.is_empty());
    assert_eq!(detail.laps.len(), 1);
    assert!(
        view.run.finished.detail.plan.is_empty(),
        "a free run has no plan"
    );
}

#[test]
fn finish_closes_the_summary_and_saves_nothing_twice() {
    let mut rig = on_the_summary();
    let page = rig.view().nav;
    let before = rig.commands.len();
    rig.ui(UiIntent::FinishRun);
    let view = rig.view();
    assert!(!view.run.finished.visible);
    assert_eq!(view.run.mode, RunMode::None);
    assert_eq!(view.nav, page, "back where the run was started");
    assert_eq!(
        &rig.commands[before..],
        &[],
        "the run was saved when the belt stopped"
    );
    assert_eq!(saves(&rig), 1);
    assert_eq!(rig.stored_runs.len(), 1);
    assert_eq!(view.history.runs.len(), 1);
    // A second Finish finds nothing to finish.
    rig.ui(UiIntent::FinishRun);
    assert_eq!(rig.commands.len(), before);
}

#[test]
fn discard_deletes_the_run_for_good() {
    let mut rig = on_the_summary();
    assert_eq!(rig.stored_runs.len(), 1);
    rig.ui(UiIntent::DiscardRun);
    let view = rig.view();
    assert!(!view.run.finished.visible);
    assert!(view.history.runs.is_empty());
    assert_eq!(view.history.undo_text, "", "no undo");
    assert!(rig.stored_runs.is_empty(), "nothing left in the store");
    assert!(rig.deleted_run.is_none(), "and nothing kept for an undo");
    // A second Discard finds nothing to delete.
    let before = rig.commands.len();
    rig.ui(UiIntent::DiscardRun);
    assert_eq!(rig.commands.len(), before);
}

#[test]
fn discard_leaves_the_other_runs_alone() {
    let mut rig = on_the_summary();
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(800));
    rig.advance(secs(20));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    assert_eq!(rig.stored_runs.len(), 2);
    let kept = rig.stored_runs[0].info.id;
    rig.ui(UiIntent::DiscardRun);
    assert_eq!(rig.stored_runs.len(), 1);
    assert_eq!(rig.stored_runs[0].info.id, kept);
    assert_eq!(rig.view().history.runs.len(), 1);
}

#[test]
fn a_run_is_not_lost_when_the_app_goes_away_on_the_summary() {
    let rig = on_the_summary();
    // Never finished. The store has the run, written when the belt stopped.
    assert_eq!(rig.stored_runs.len(), 1);
    let stored = rig.stored_runs[0].info.clone();

    // The next start of the app lists it, with no summary and no run open.
    let mut next = Rig::connected();
    next.input(Input::RunsLoaded(vec![stored.clone()]));
    let view = next.view();
    assert!(!view.run.finished.visible);
    assert_eq!(view.run.mode, RunMode::None);
    assert_eq!(view.history.runs.len(), 1);
    assert_eq!(view.history.detail.distance_m, {
        i32::try_from(stored.distance.metres()).unwrap_or(i32::MAX)
    });
}

#[test]
fn closing_the_window_on_the_summary_closes_at_once() {
    let mut rig = on_the_summary();
    rig.ui(UiIntent::CloseRequested);
    assert!(
        rig.view().quit,
        "no run is open and the run is saved already"
    );
    assert_eq!(rig.stored_runs.len(), 1);
}

#[test]
fn nothing_is_sent_to_the_belt_from_the_summary() {
    let mut rig = on_the_summary();
    let writes = rig.write_count();
    for intent in [
        UiIntent::RequestSpeed(1200),
        UiIntent::RequestSpeedDelta(50),
        UiIntent::RequestIncline(30),
        UiIntent::RequestInclineDelta(5),
        UiIntent::Pause,
        UiIntent::Resume,
        UiIntent::Lap,
        UiIntent::SkipStep,
        UiIntent::ConfirmStart,
        UiIntent::SendAndResume,
        UiIntent::StartFreeRun,
        UiIntent::StartSelected,
    ] {
        rig.ui(intent);
        rig.advance(secs(2));
    }
    rig.advance(secs(60));
    assert_eq!(rig.writes_since(writes), &[], "no command on the summary");
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    let view = rig.view();
    assert!(view.run.finished.visible, "the summary stays");
    assert_eq!(view.run.mode, RunMode::None, "and no new run was opened");
}

#[test]
fn a_new_run_starts_only_after_the_summary_was_left() {
    let mut rig = on_the_summary();
    rig.ui(UiIntent::StartFreeRun);
    assert_eq!(rig.view().run.mode, RunMode::None);
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::StartFreeRun);
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::Free);
    assert!(!run.finished.visible);
    assert!(!run.stopping);
}

#[test]
fn a_belt_stopped_on_the_console_leads_to_the_same_summary() {
    // A machine the app cannot stop: Stop slows the belt and asks for the console.
    let mut rig = running_free_on(no_machine_stop());
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::Free, "the belt still moves");
    assert!(run.stopping);
    assert!(!run.finished.visible);
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    rig.advance(secs(10));
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert_eq!(view.run.mode, RunMode::None);
    assert_eq!(rig.stored_runs.len(), 1);
}

#[test]
fn a_link_lost_during_the_ramp_down_does_not_block_the_summary_or_finish() {
    let mut rig = running_free();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(2));
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::Free, "the run screen stays, with Stop");
    assert!(!run.finished.visible);

    // The link-lost notice offers to end the run: that leads to the summary.
    rig.ui(UiIntent::EndRunAndSave);
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert_eq!(rig.stored_runs.len(), 1);

    // Finish works with the link still down, and writes nothing.
    let writes = rig.write_count();
    rig.ui(UiIntent::FinishRun);
    assert!(!rig.view().run.finished.visible);
    assert_eq!(rig.writes_since(writes), &[]);
}

#[test]
fn a_stop_that_expires_without_a_link_leads_to_the_summary() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(90));
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert_eq!(rig.stored_runs.len(), 1);
    rig.ui(UiIntent::FinishRun);
    assert!(!rig.view().run.finished.visible);
}

#[test]
fn a_link_lost_on_the_summary_changes_nothing() {
    let mut rig = on_the_summary();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(30));
    assert!(rig.view().run.finished.visible);
    rig.ui(UiIntent::FinishRun);
    assert!(!rig.view().run.finished.visible);
    assert_eq!(rig.stored_runs.len(), 1);
}

#[test]
fn a_run_with_nothing_recorded_has_no_summary() {
    // Opened and stopped before the belt ever moved: nothing to save, as before.
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(10));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert!(!view.run.finished.visible);
    assert_eq!(saves(&rig), 0);
    assert!(view.history.runs.is_empty());
}

#[test]
fn a_workout_summary_shows_the_plan_and_how_much_of_it_was_done() {
    let mut rig = Rig::connected();
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(60));
    rig.ui(UiIntent::SkipStep);
    rig.advance(secs(30));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    let finished = rig.view().run.finished;
    assert!(finished.visible);
    assert!(finished.workout);
    assert!(!finished.detail.plan.is_empty());
    assert_eq!(finished.detail.plan_peak, 1091, "the plan's fastest step");
    // One step skipped, stopped in the second.
    assert_eq!(finished.detail.plan_note, "stopped in step 2 of 21");
    assert!(finished.detail.title.ends_with("Anaerobic intervals"));
}

#[test]
fn export_on_the_summary_writes_the_fit_file_of_this_run() {
    let mut rig = on_the_summary();
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(800));
    rig.advance(secs(20));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    // The History's selection is elsewhere; the summary still exports its own run.
    rig.ui(UiIntent::SelectRun(1));
    let id = rig.app.history().runs()[0].id;
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    let exported = rig
        .commands
        .iter()
        .rev()
        .find_map(|c| match c {
            Command::ExportRun {
                info, format, ask, ..
            } => Some((info.id, *format, *ask)),
            _ => None,
        })
        .expect("an export was asked for");
    // The user asked for the file, so he is asked where it goes.
    assert_eq!(exported, (id, RunFormat::Fit, true));
    assert_eq!(rig.run_files.len(), 1);
    let history = rig.view().history;
    assert!(history.export_ok);
    assert_ne!(history.export_message, "");
    // Leaving the summary lets the result go.
    rig.ui(UiIntent::FinishRun);
    assert_eq!(rig.view().history.export_message, "");
    assert_eq!(rig.run_files.len(), 1, "no second file: the setting is off");
}

#[test]
fn finish_exports_a_fit_file_when_the_setting_is_on() {
    let mut rig = running_free();
    assert!(
        !rig.view().settings.export_fit_on_finish,
        "off unless switched on"
    );
    rig.ui(UiIntent::SetOption(SettingKey::ExportFitOnFinish, true));
    assert!(rig.view().settings.export_fit_on_finish);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    assert!(rig.run_files.is_empty(), "not before Finish");
    rig.ui(UiIntent::FinishRun);
    assert_eq!(rig.run_files.len(), 1);
    // Nobody asked for this file at this moment: no question where to save it.
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::ExportRun { ask: false, .. })),
        "the export on Finish goes to the usual folder"
    );
    assert!(
        rig.run_files[0].0.ends_with(".fit"),
        "{}",
        rig.run_files[0].0
    );
    let view = rig.view();
    assert!(!view.run.finished.visible);
    // The result is a toast: there is no export sheet open to show it.
    let toast = view.notices.toasts.last().expect("a toast");
    assert_eq!(toast.title, "FIT file exported");
    assert_eq!(toast.tone, ToastTone::Info);
    assert_eq!(view.history.export_message, "");
}

#[test]
fn a_failed_export_on_finish_is_said_and_the_run_stays_saved() {
    let mut rig = running_free();
    rig.ui(UiIntent::SetOption(SettingKey::ExportFitOnFinish, true));
    rig.run_export_error = Some("The folder cannot be written.".to_owned());
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    rig.ui(UiIntent::FinishRun);
    let view = rig.view();
    let toast = view.notices.toasts.last().expect("a toast");
    assert_eq!(toast.title, "FIT file not exported");
    assert_eq!(toast.tone, ToastTone::Warning);
    assert_eq!(rig.stored_runs.len(), 1);
    assert_eq!(view.history.runs.len(), 1);
}

#[test]
fn discard_exports_nothing_even_with_the_setting_on() {
    let mut rig = running_free();
    rig.ui(UiIntent::SetOption(SettingKey::ExportFitOnFinish, true));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    rig.ui(UiIntent::DiscardRun);
    assert!(rig.run_files.is_empty());
    assert!(rig.stored_runs.is_empty());
}

// --- a machine the app cannot stop must not hold the run ------------------------------------

/// A free run on a machine that sends data and takes no commands; the belt runs.
fn view_only() -> Rig {
    let mut rig = Rig::new(SimConfig::data_only());
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.advance(secs(5));
    rig
}

#[test]
fn stop_on_a_view_only_machine_saves_the_run_at_once_and_warns_about_the_belt() {
    let mut rig = view_only();
    rig.ui(UiIntent::Stop);
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::None);
    assert!(run.finished.visible);
    assert!(run.finished.belt_may_move);
    assert_eq!(saves(&rig), 1);
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);

    // The warning stays while the belt moves, and goes once the machine says it stands.
    rig.advance(secs(60));
    assert!(rig.view().run.finished.belt_may_move);
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    rig.advance(secs(10));
    let finished = rig.view().run.finished;
    assert!(finished.visible);
    assert!(!finished.belt_may_move);
    assert_eq!(rig.writes, vec![], "nothing was ever sent");
}

#[test]
fn a_view_only_belt_stopped_first_ends_without_a_warning() {
    let mut rig = view_only();
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    rig.advance(secs(10));
    rig.ui(UiIntent::Stop);
    let finished = rig.view().run.finished;
    assert!(finished.visible);
    assert!(!finished.belt_may_move);
}

#[test]
fn a_view_only_machine_that_goes_silent_or_drops_the_link_does_not_hold_the_run() {
    // Silent: the belt was stopped on the console and no packet says so.
    let mut rig = view_only();
    rig.tick_model(secs(30));
    rig.ui(UiIntent::Stop);
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert!(view.run.finished.belt_may_move, "nothing says it stands");

    // Link gone: no minute of waiting for a Stop that can never be sent.
    let mut rig = view_only();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    let view = rig.view();
    assert!(view.run.finished.visible);
    assert!(view.run.finished.belt_may_move);
    assert_eq!(saves(&rig), 1);

    // The old Stop asks nothing in the next run.
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(10));
    rig.ui(UiIntent::StartFreeRun);
    rig.advance(secs(5));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::Free);
    assert!(!view.run.stopping && !view.run.stop_latched);
    assert!(!view.notices.reconnect.visible);
    assert!(view.run.telemetry.live);
    assert!(view.run.telemetry.elapsed_s >= 4, "the run is timed");
}

#[test]
fn where_the_app_can_only_slow_the_belt_the_second_stop_ends_the_run() {
    let mut rig = running_free_on(no_machine_stop());
    rig.ui(UiIntent::Stop);
    // Still slowing down: a second Stop does not let go of the belt.
    rig.advance(secs(1));
    rig.ui(UiIntent::Stop);
    assert_eq!(rig.view().run.mode, RunMode::Free);
    rig.advance(secs(40));
    let run = rig.view().run;
    assert_eq!(run.mode, RunMode::Free, "waits for the console");
    assert!(run.stopping);

    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    let run = rig.view().run;
    assert!(run.finished.visible);
    assert!(run.finished.belt_may_move);
    rig.advance(secs(5));
    assert!(
        rig.moving_writes_since(before).iter().all(|w| matches!(
            w,
            fennecpace_ftms::codec::control_point::Request::SetTargetSpeed(100)
        )),
        "at most the slowest speed again"
    );
}

#[test]
fn a_second_stop_ends_the_run_when_a_controlled_machine_goes_silent() {
    let mut rig = running_free();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(1));
    rig.tick_model(secs(6));
    let run = rig.view().run;
    assert_eq!(
        run.mode,
        RunMode::Free,
        "silence alone is no proof of a stop"
    );
    rig.ui(UiIntent::Stop);
    assert!(rig.view().run.finished.visible);
}
