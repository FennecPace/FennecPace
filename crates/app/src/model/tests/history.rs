//! Saved runs end to end: saving, loading the list, the series on demand, delete with undo,
//! delete all.

use std::time::Duration;

use fennecpace_core::session::{RunId, UnixMillis};

use super::{Rig, secs};
use crate::model::history::{RunInfo, StoredRun};
use crate::model::local_time::UtcOffset;
use crate::model::toasts::UNDO_LIFETIME;
use crate::model::{Command, Input, UiIntent};
use crate::run_export::RunFormat;

/// Runs a free run of `secs` seconds at 10 km/h and stops it.
fn free_run(rig: &mut Rig, seconds: u64) {
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(seconds));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(15));
}

fn saved(rig: &Rig) -> Vec<&StoredRun> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            Command::SaveRun(run) => Some(&**run),
            _ => None,
        })
        .collect()
}

/// A stored run as the driver would list it, `n` minutes after the test clock's day.
pub(super) fn listed(n: u128) -> RunInfo {
    let start = UnixMillis(1_796_000_000_000 + u64::try_from(n).unwrap() * 60_000);
    RunInfo {
        plan: None,
        imported: false,
        id: RunId::from_u128(n),
        start,
        // As the driver lists it: with the offset of its start (UTC here).
        utc_offset: Some(UtcOffset::UTC),
        end: UnixMillis(start.0 + 60_000),
        name: format!("Run {n}"),
        workout: None,
        simulated: false,
        moving_time: secs(60),
        paused_time: Duration::ZERO,
        distance: fennecpace_core::units::Distance::from_metres(150),
        correction: fennecpace_core::session::Correction::NONE,
        ascent_m: None,
        kcal: None,
        link_lost: Duration::ZERO,
        max_speed: fennecpace_core::units::Speed::from_centi_kmh(900),
        max_incline: None,
        avg_hr: None,
        max_hr: None,
        laps: Vec::new(),
        pauses: Some(Vec::new()),
    }
}

#[test]
fn a_finished_run_is_saved_with_its_series_and_marked_simulated() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 60);
    let runs = saved(&rig);
    assert_eq!(runs.len(), 1);
    let run = runs[0];
    assert_eq!(run.info.name, "Free run");
    assert!(run.info.workout.is_none());
    assert!(run.info.simulated, "recorded on the simulator");
    assert!(run.info.distance.metres() > 0);
    assert!(run.samples.len() >= 59, "{} samples", run.samples.len());
    assert!(run.info.start <= run.info.end);
    assert!(run.info.elapsed() >= run.info.moving_time);
    assert_eq!(run.info.max_speed.centi_kmh(), 1000);
    let view = rig.view().history;
    assert_eq!(view.runs.len(), 1);
    assert!(view.runs[0].simulated);
    assert!(!view.detail.loading, "the series of a new run is in memory");
    assert!(!view.detail.chart.is_empty());
}

#[test]
fn a_run_keeps_the_local_offset_of_its_start_and_is_dated_with_it() {
    let mut rig = Rig::connected();
    // The rig's clock starts at 2026-12-09 00:00 UTC: 23:00 on Tuesday at UTC-01:00.
    let west = UtcOffset::from_seconds(-3600);
    rig.utc_offset = west;
    rig.advance(secs(1));
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    // The offset changes during the run (daylight saving, a new zone): the run keeps its own.
    rig.utc_offset = Some(UtcOffset::UTC);
    rig.advance(secs(30));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(15));
    let runs = saved(&rig);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].info.utc_offset, west);
    let view = rig.view().history;
    assert_eq!(view.runs[0].date, "Tue 8 Dec");
    assert!(view.detail.title.starts_with("Tue 8 Dec · "));
}

#[test]
fn a_run_without_a_known_offset_is_dated_in_utc_and_says_so() {
    let mut rig = Rig::connected();
    rig.utc_offset = None;
    rig.advance(secs(1));
    free_run(&mut rig, 30);
    assert_eq!(saved(&rig)[0].info.utc_offset, None);
    assert_eq!(rig.view().history.runs[0].date, "Wed 9 Dec (UTC)");
}

#[test]
fn listed_runs_are_dated_with_their_own_offset() {
    let mut rig = Rig::connected();
    // 2026-12-09 00:00 UTC: Wednesday in UTC+09:00 and in UTC, Tuesday at UTC-05:00.
    let at = UnixMillis(1_796_774_400_000);
    let run = |n: u128, offset: Option<UtcOffset>| RunInfo {
        start: UnixMillis(at.0 + u64::try_from(n).unwrap()),
        utc_offset: offset,
        ..listed(n)
    };
    rig.input(Input::RunsLoaded(vec![
        run(3, UtcOffset::from_seconds(9 * 3600)),
        run(2, UtcOffset::from_seconds(-5 * 3600)),
        run(1, None),
    ]));
    let dates: Vec<String> = rig
        .view()
        .history
        .runs
        .iter()
        .map(|r| r.date.to_string())
        .collect();
    assert_eq!(dates, ["Wed 9 Dec", "Tue 8 Dec", "Wed 9 Dec (UTC)"]);
}

#[test]
fn a_run_with_nothing_recorded_is_not_saved() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(5));
    assert!(saved(&rig).is_empty());
    assert!(rig.app.history().is_empty());
}

#[test]
fn the_stored_list_loads_and_the_series_comes_on_demand() {
    let mut rig = Rig::connected();
    let mut one = StoredRun {
        info: listed(1),
        samples: Vec::new(),
    };
    one.samples = vec![fennecpace_core::session::Sample {
        time: secs(1),
        speed: fennecpace_core::units::Speed::from_centi_kmh(900),
        incline: None,
        distance: fennecpace_core::units::Distance::from_metres(2),
        heart_rate: None,
    }];
    rig.stored_runs.push(one);
    rig.stored_runs.push(StoredRun {
        info: listed(2),
        samples: Vec::new(),
    });
    let before = rig.commands.len();
    rig.input(Input::RunsLoaded(vec![listed(1), listed(2)]));
    let view = rig.view().history;
    assert_eq!(view.runs.len(), 2);
    assert_eq!(view.runs[0].name, "Run 2", "newest first");
    // The newest is selected and its (empty) series was asked for and answered.
    assert!(rig.commands[before..].contains(&Command::LoadRunSeries(RunId::from_u128(2))));
    assert!(!view.detail.loading);
    assert!(view.detail.chart.is_empty());
    rig.ui(UiIntent::SelectRun(1));
    let view = rig.view().history;
    assert_eq!(view.detail.title, "Mon 30 Nov · Run 1");
    assert_eq!(view.detail.chart.len(), 1);
    // Selecting it again asks for nothing more.
    let before = rig.commands.len();
    rig.ui(UiIntent::SelectRun(1));
    assert!(rig.commands[before..].is_empty());
}

#[test]
fn a_series_that_cannot_be_read_leaves_the_totals() {
    let mut rig = Rig::connected();
    // Not in the rig's store: the answer is None.
    rig.input(Input::RunsLoaded(vec![listed(1)]));
    let view = rig.view().history;
    assert_eq!(view.detail.distance_m, 150);
    assert!(!view.detail.loading);
    assert!(view.detail.chart.is_empty());
}

#[test]
fn a_run_finished_before_the_list_came_stays_on_top() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 30);
    rig.input(Input::RunsLoaded(vec![listed(1)]));
    let view = rig.view().history;
    assert_eq!(view.runs.len(), 2);
    assert_eq!(view.runs[0].name, "Free run");
    assert_eq!(view.selected_index, 0);
}

#[test]
fn delete_and_undo_bring_the_file_back() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 30);
    rig.ui(UiIntent::FinishRun);
    free_run(&mut rig, 30);
    rig.ui(UiIntent::FinishRun);
    assert_eq!(rig.stored_runs.len(), 2);
    let newest = rig.app.history().runs()[0].id;
    rig.ui(UiIntent::DeleteRun(0));
    assert!(rig.commands.contains(&Command::DeleteRun(newest)));
    assert_eq!(rig.stored_runs.len(), 1);
    let view = rig.view().history;
    assert_eq!(view.runs.len(), 1);
    assert!(
        view.undo_text.starts_with("Deleted “Free run"),
        "{}",
        view.undo_text
    );
    rig.ui(UiIntent::UndoDeleteRun);
    assert!(rig.commands.contains(&Command::RestoreRun(newest)));
    assert_eq!(rig.stored_runs.len(), 2, "the file is back");
    let view = rig.view().history;
    assert_eq!(view.runs.len(), 2);
    assert_eq!(view.selected_index, 0);
    assert_eq!(view.undo_text, "");
    // Undo again does nothing.
    let before = rig.commands.len();
    rig.ui(UiIntent::UndoDeleteRun);
    assert!(rig.commands[before..].is_empty());
}

#[test]
fn dismissing_the_undo_forgets_the_deleted_run() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 30);
    rig.ui(UiIntent::DeleteRun(0));
    rig.ui(UiIntent::DismissRunUndo);
    assert!(rig.commands.contains(&Command::ForgetDeletedRun));
    assert!(rig.deleted_run.is_none());
    assert_eq!(rig.view().history.undo_text, "");
    assert!(rig.view().history.runs.is_empty());
}

#[test]
fn the_undo_of_a_deleted_run_goes_by_itself_and_forgets_the_run() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 30);
    rig.ui(UiIntent::FinishRun);
    let short = Duration::from_millis(100);
    rig.ui(UiIntent::DeleteRun(0));
    rig.advance(UNDO_LIFETIME.saturating_sub(short));
    assert_ne!(rig.view().history.undo_text, "");
    assert!(!rig.commands.contains(&Command::ForgetDeletedRun));
    rig.advance(short);
    assert_eq!(rig.view().history.undo_text, "");
    assert!(rig.deleted_run.is_none());
    rig.advance(UNDO_LIFETIME);
    let forgotten = |c: &&Command| **c == Command::ForgetDeletedRun;
    assert_eq!(rig.commands.iter().filter(forgotten).count(), 1, "once");
}

#[test]
fn deleting_the_opened_run_moves_to_its_neighbour() {
    let mut rig = Rig::connected();
    rig.input(Input::RunsLoaded(vec![listed(1), listed(2), listed(3)]));
    // Newest first: 3, 2, 1. Open the middle one and delete it.
    rig.ui(UiIntent::SelectRun(1));
    rig.ui(UiIntent::DeleteRun(1));
    let view = rig.view().history;
    assert_eq!(view.selected_index, 1);
    assert_eq!(
        view.detail.title, "Mon 30 Nov · Run 1",
        "the next older run"
    );
    // The last one deleted: the selection goes to the one before.
    rig.ui(UiIntent::DeleteRun(1));
    let view = rig.view().history;
    assert_eq!(view.selected_index, 0);
    assert_eq!(view.detail.title, "Mon 30 Nov · Run 3");
    // Deleting a run that is not opened keeps the opened one.
    rig.input(Input::RunsLoaded(vec![listed(4)]));
    let view = rig.view().history;
    assert_eq!(view.detail.title, "Mon 30 Nov · Run 3");
    rig.ui(UiIntent::DeleteRun(0));
    assert_eq!(rig.view().history.detail.title, "Mon 30 Nov · Run 3");
    // The last run gone: an empty detail.
    rig.ui(UiIntent::DeleteRun(0));
    let view = rig.view().history;
    assert!(view.runs.is_empty());
    assert_eq!(view.detail.title, "");
    // An index outside the list does nothing.
    let before = rig.commands.len();
    rig.ui(UiIntent::DeleteRun(0));
    rig.ui(UiIntent::DeleteRun(-1));
    assert!(rig.commands[before..].is_empty());
}

#[test]
fn delete_all_clears_the_list_and_the_store() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 30);
    free_run(&mut rig, 30);
    rig.ui(UiIntent::DeleteRun(1));
    rig.ui(UiIntent::DeleteAllRuns);
    assert!(rig.commands.contains(&Command::DeleteAllRuns));
    assert!(rig.stored_runs.is_empty());
    assert!(rig.deleted_run.is_none());
    let view = rig.view().history;
    assert!(view.runs.is_empty());
    assert_eq!(view.undo_text, "", "no undo after delete all");
    // With nothing left there is nothing to send.
    let before = rig.commands.len();
    rig.ui(UiIntent::DeleteAllRuns);
    assert!(rig.commands[before..].is_empty());
}

// --- export as a file ---------------------------------------------------------------------

#[test]
fn the_pauses_of_a_run_are_kept_and_add_up_to_the_paused_time() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(20));
    rig.ui(UiIntent::Pause);
    rig.advance(secs(10));
    rig.ui(UiIntent::Resume);
    rig.advance(secs(20));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(15));
    let runs = saved(&rig);
    let info = &runs[0].info;
    let pauses = info.pauses.as_ref().expect("pauses are known");
    assert!(pauses.len() >= 2, "{pauses:?}");
    let sum: Duration = pauses.iter().map(|p| p.length).sum();
    assert_eq!(sum, info.paused_time);
    assert!(pauses.windows(2).all(|w| w[0].at < w[1].at), "in order");
    // The user's pause began after about 20 s (the belt slows down first) and lasted 10 s.
    assert!(
        pauses
            .iter()
            .any(|p| p.at >= secs(15) && p.at <= secs(23) && p.length >= secs(10)),
        "{pauses:?}"
    );
}

#[test]
fn a_recorded_run_exports_as_fit_and_tcx() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 30);
    let run = saved(&rig)[0].clone();
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    rig.ui(UiIntent::ExportRun(RunFormat::Tcx));
    let names: Vec<&str> = rig.run_files.iter().map(|f| f.0.as_str()).collect();
    let base = crate::persist::runs::base_name(run.info.start, run.info.utc_offset);
    assert_eq!(
        names,
        [
            format!("fennecpace-{base}.fit"),
            format!("fennecpace-{base}.tcx")
        ]
    );
    assert_eq!(fit_records(&rig.run_files[0].1), run.samples.len());
    fennecpace_fit::decode::well_formed(std::str::from_utf8(&rig.run_files[1].1).unwrap());
    let view = rig.view().history;
    assert!(view.export_ok);
    assert!(!view.export_busy);
    assert!(
        view.export_message.ends_with(".tcx"),
        "{}",
        view.export_message
    );
}

/// How many record messages a FIT file holds.
fn fit_records(bytes: &[u8]) -> usize {
    fennecpace_fit::decode::decode(bytes)
        .into_iter()
        .filter(|m| m.global == 20)
        .count()
}

#[test]
fn a_run_whose_series_is_not_in_memory_is_read_for_the_export() {
    let mut rig = Rig::connected();
    let mut one = StoredRun {
        info: listed(1),
        samples: Vec::new(),
    };
    one.samples = (1..=60)
        .map(|t| fennecpace_core::session::Sample {
            time: secs(t),
            speed: fennecpace_core::units::Speed::from_centi_kmh(900),
            incline: None,
            distance: fennecpace_core::units::Distance::from_metres(u32::try_from(t * 2).unwrap()),
            heart_rate: Some(130),
        })
        .collect();
    rig.stored_runs.push(one);
    // Straight to the model: the request for the series is not answered.
    let commands = rig.app.handle(Input::RunsLoaded(vec![listed(1)]));
    assert!(commands.contains(&Command::LoadRunSeries(RunId::from_u128(1))));
    assert!(rig.view().history.detail.loading);
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    let asked = rig.commands.iter().find_map(|c| match c {
        Command::ExportRun { samples, .. } => Some(samples.clone()),
        _ => None,
    });
    assert_eq!(asked, Some(None), "the model had no series to hand over");
    assert_eq!(rig.run_files.len(), 1);
    assert_eq!(fit_records(&rig.run_files[0].1), 60, "read from the store");
    assert!(rig.view().history.export_ok);
}

#[test]
fn a_failed_export_is_shown_and_can_be_tried_again() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 30);
    rig.run_export_error = Some("the disk is full".to_owned());
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    let view = rig.view().history;
    assert!(!view.export_ok);
    assert!(!view.export_busy);
    assert_eq!(view.export_message, "the disk is full");
    rig.run_export_error = None;
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    let view = rig.view().history;
    assert!(view.export_ok);
    assert_eq!(rig.run_files.len(), 1);
    // Closing the sheet lets the result go.
    rig.ui(UiIntent::DismissRunExport);
    assert_eq!(rig.view().history.export_message, "");
}

#[test]
fn a_series_that_cannot_be_read_fails_the_export_in_plain_words() {
    let mut rig = Rig::connected();
    // Not in the rig's store.
    rig.input(Input::RunsLoaded(vec![listed(1)]));
    rig.ui(UiIntent::ExportRun(RunFormat::Tcx));
    let view = rig.view().history;
    assert!(!view.export_ok);
    assert_eq!(
        view.export_message,
        "the run's measurements could not be read"
    );
    assert!(rig.run_files.is_empty());
}

#[test]
fn one_export_at_a_time_and_none_without_runs() {
    let mut rig = Rig::connected();
    let before = rig.commands.len();
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    assert!(rig.commands[before..].is_empty(), "no run to export");
    free_run(&mut rig, 10);
    // Straight to the model: the export is not answered yet.
    let first = rig
        .app
        .handle(Input::Ui(UiIntent::ExportRun(RunFormat::Fit)));
    assert_eq!(first.len(), 1);
    assert!(rig.view().history.export_busy);
    let second = rig
        .app
        .handle(Input::Ui(UiIntent::ExportRun(RunFormat::Tcx)));
    assert!(second.is_empty(), "one at a time");
    // Closing the sheet does not drop the answer of an export under way.
    rig.ui(UiIntent::DismissRunExport);
    rig.input(Input::RunExported(Ok("Saved".to_owned())));
    assert!(rig.view().history.export_ok);
}

#[test]
fn selecting_another_run_lets_the_export_result_go() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 10);
    rig.ui(UiIntent::FinishRun);
    free_run(&mut rig, 10);
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    assert!(rig.view().history.export_ok);
    rig.ui(UiIntent::SelectRun(1));
    assert_eq!(rig.view().history.export_message, "");
}

#[test]
fn a_run_is_saved_where_the_dialog_says_and_a_cancel_says_nothing() {
    let mut rig = Rig::connected();
    free_run(&mut rig, 30);
    rig.export_later = true;
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    rig.input(Input::RunExported(
        Ok("Saved as /chosen/run.fit".to_owned()),
    ));
    let view = rig.view().history;
    assert!(view.export_ok && !view.export_busy);
    assert_eq!(view.export_message, "Saved as /chosen/run.fit");
    rig.ui(UiIntent::ExportRun(RunFormat::Tcx));
    assert!(rig.view().history.export_busy);
    rig.input(Input::ExportCancelled(crate::export::FileKind::Run));
    let view = rig.view().history;
    assert!(!view.export_busy && view.export_message.is_empty());
    rig.ui(UiIntent::ExportRun(RunFormat::Fit));
    rig.input(Input::RunExported(Ok(
        "Saved as /home/me/Documents/r.fit".to_owned()
    )));
    assert_eq!(
        rig.view().history.export_message,
        "Saved as /home/me/Documents/r.fit"
    );
}
