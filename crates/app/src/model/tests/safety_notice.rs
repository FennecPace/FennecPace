//! The safety notice: shown at the first start and after a raised version, gone once agreed,
//! written at once; while it is up the model refuses everything that could move a belt or
//! change a machine; an import does not carry the agreement; never during a run.
//!
//! Most refusals are tested from a state in which everything else would allow the intent (a
//! connected, checked machine with the notice put back up by hand): the notice alone is what
//! refuses it.

use fennecpace_sim::SimConfig;

use super::{Rig, agreed, running_free, secs};
use crate::backup::Imported;
use crate::model::App;
use crate::model::safety_notice::{self, VERSION};
use crate::model::settings::Settings;
use crate::model::types::{Command, Input, SIMULATOR_KEY, SettingKey, UiIntent};
use crate::model::view::{CheckStage, RunMode};

const FLAGS: &str = "simulated-treadmill,machine-check";

/// A fresh install: never agreed.
fn first_start() -> Rig {
    Rig::first_start(Settings::default(), Some(FLAGS), SimConfig::full_control())
}

/// An agreed rig, connected to the simulator, with the notice put up again: everything but the
/// notice would allow a run, a check, a connect.
fn ready_behind_the_notice() -> Rig {
    let mut rig = Rig::with(Settings::default(), Some(FLAGS), SimConfig::full_control());
    rig.connect();
    rig.app.safety.due = true;
    assert!(rig.view().safety_notice.shown);
    rig
}

fn shown(rig: &Rig) -> bool {
    rig.view().safety_notice.shown
}

fn count(rig: &Rig, pick: fn(&Command) -> bool) -> usize {
    rig.commands.iter().filter(|c| pick(c)).count()
}

#[test]
fn the_first_start_shows_it() {
    let rig = first_start();
    let view = rig.view().safety_notice;
    assert!(view.shown);
    assert_eq!(view.title, "Before you run");
    assert_eq!(view.points.len(), 5);
    assert_eq!(view.agree, "I understand and agree");
}

#[test]
fn agreeing_stores_the_version_at_once_and_hides_it() {
    let mut rig = first_start();
    rig.ui(UiIntent::AgreeSafetyNotice);
    assert!(!shown(&rig));
    assert_eq!(rig.app.settings().safety_notice, VERSION);
    let [written] = rig.agreements.as_slice() else {
        panic!("one write of the agreement: {:?}", rig.agreements);
    };
    assert_eq!(written.safety_notice, VERSION);
    // Agreed once: a second tap writes nothing.
    rig.ui(UiIntent::AgreeSafetyNotice);
    assert_eq!(rig.agreements.len(), 1);
}

#[test]
fn a_second_start_does_not_show_it() {
    let mut rig = first_start();
    rig.ui(UiIntent::AgreeSafetyNotice);
    let stored = rig.agreements.last().cloned().expect("written");
    let next = App::new(stored, None);
    assert!(!next.view().safety_notice.shown);
}

#[test]
fn an_older_agreement_shows_the_raised_version_once_more() {
    let older = Settings {
        safety_notice: VERSION - 1,
        ..Settings::default()
    };
    let mut rig = Rig::first_start(older, Some(FLAGS), SimConfig::full_control());
    assert!(shown(&rig), "agreed to {} only", VERSION - 1);
    rig.ui(UiIntent::AgreeSafetyNotice);
    let stored = rig.agreements.last().cloned().expect("written");
    assert_eq!(stored.safety_notice, VERSION);
    assert!(!App::new(stored, None).view().safety_notice.shown);
}

#[test]
fn a_newer_agreement_counts_as_agreed() {
    // An older app after a newer one.
    let newer = Settings {
        safety_notice: VERSION + 1,
        ..Settings::default()
    };
    let app = App::new(newer, None);
    assert!(!app.view().safety_notice.shown);
    assert_eq!(app.settings().safety_notice, VERSION + 1, "kept as it is");
}

#[test]
fn a_failed_write_hides_it_for_the_session_says_so_and_shows_it_at_the_next_start() {
    let mut rig = first_start();
    rig.agreement_save_error = Some("no space left".to_owned());
    rig.ui(UiIntent::AgreeSafetyNotice);
    assert!(!shown(&rig), "gone for this session");
    let toasts = rig.view().notices.toasts;
    assert!(
        toasts
            .iter()
            .any(|t| t.title == "Agreement not saved" && t.message.contains("no space left")),
        "{toasts:?}"
    );
    // The version in force went back: no later write stores the agreement.
    assert_eq!(rig.app.settings().safety_notice, 0);
    rig.ui(UiIntent::SetOption(SettingKey::LapSound, false));
    let Some(Command::SaveSettings(later)) = rig
        .commands
        .iter()
        .rev()
        .find(|c| matches!(c, Command::SaveSettings(_)))
    else {
        panic!("the setting was saved");
    };
    assert_eq!(later.safety_notice, 0);
    assert!(App::new(later.clone(), None).view().safety_notice.shown);
    // The rest of the app works this session.
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    assert_eq!(rig.view().run.mode, RunMode::Free);
}

// ------------------------------------------------------------------------- refused intents

#[test]
fn no_treadmill_connects_under_it() {
    let mut rig = first_start();
    rig.bluetooth = true;
    rig.ui(UiIntent::StartScan);
    rig.input(Input::ScanResult(vec![crate::model::types::Found {
        id: "AA:BB".to_owned(),
        name: Some("Treadmill".to_owned()),
        kind: crate::model::types::FoundKind::Treadmill,
        rssi: Some(-60),
    }]));
    rig.ui(UiIntent::Connect("AA:BB".to_owned()));
    assert_eq!(count(&rig, |c| matches!(c, Command::Connect(_))), 0);
}

#[test]
fn the_simulator_does_not_connect_under_it() {
    let mut rig = first_start();
    rig.ui(UiIntent::ConnectSimulator);
    rig.advance(secs(1));
    assert_eq!(count(&rig, |c| matches!(c, Command::Connect(_))), 0);
    assert!(rig.writes.is_empty());
}

#[test]
fn no_free_run_starts_under_it() {
    let mut rig = ready_behind_the_notice();
    rig.ui(UiIntent::StartFreeRun);
    assert_eq!(rig.view().run.mode, RunMode::None);
}

#[test]
fn no_workout_starts_under_it() {
    let mut rig = ready_behind_the_notice();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert!(!rig.view().notices.start_confirm.visible);
}

#[test]
fn no_check_starts_under_it() {
    let mut rig = ready_behind_the_notice();
    rig.ui(UiIntent::CheckDevice(SIMULATOR_KEY.to_owned()));
    assert_eq!(rig.view().check.stage, CheckStage::Closed);
    assert_eq!(count(&rig, |c| matches!(c, Command::StartCheck(_))), 0);
}

#[test]
fn no_control_test_starts_under_it() {
    let mut rig = Rig::with(Settings::default(), Some(FLAGS), SimConfig::full_control());
    rig.ui(UiIntent::CheckDevice(SIMULATOR_KEY.to_owned()));
    rig.app.safety.due = true;
    let writes = rig.write_count();
    rig.finish_check();
    rig.advance(secs(5));
    assert_eq!(rig.view().check.stage, CheckStage::Result, "not by itself");
    rig.ui(UiIntent::StartControlTest);
    rig.advance(secs(1));
    rig.ui(UiIntent::ConfirmControlTest);
    rig.advance(secs(5));
    assert_eq!(rig.view().check.stage, CheckStage::Result);
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert!(rig.moving_writes_since(writes).is_empty());
}

#[test]
fn no_control_is_asked_and_no_target_sent_under_it() {
    let mut rig = ready_behind_the_notice();
    let writes = rig.write_count();
    rig.ui(UiIntent::RequestControl);
    rig.ui(UiIntent::RequestSpeed(800));
    rig.ui(UiIntent::RequestIncline(20));
    rig.ui(UiIntent::Resume);
    rig.advance(secs(2));
    assert!(
        rig.writes_since(writes).is_empty(),
        "{:?}",
        rig.writes_since(writes)
    );
}

#[test]
fn no_setting_changes_under_it() {
    let mut rig = first_start();
    let before = rig.app.settings().clone();
    rig.ui(UiIntent::ChangeCapSpeed(500));
    rig.ui(UiIntent::SetOption(SettingKey::GentleStop, false));
    rig.ui(UiIntent::SetFeature(
        "simulated-treadmill".to_owned(),
        false,
    ));
    assert_eq!(rig.app.settings(), &before);
    assert_eq!(count(&rig, |c| matches!(c, Command::SaveSettings(_))), 0);
}

#[test]
fn no_import_starts_under_it() {
    let mut rig = first_start();
    rig.ui(UiIntent::ImportData);
    assert_eq!(
        count(&rig, |c| matches!(
            c,
            Command::FindImport | Command::ApplyImport
        )),
        0
    );
}

#[test]
fn scanning_and_closing_stay_possible_under_it() {
    let mut rig = first_start();
    rig.ui(UiIntent::StartScan);
    assert_eq!(count(&rig, |c| matches!(c, Command::StartScan)), 1);
    rig.ui(UiIntent::CloseRequested);
    assert!(rig.view().quit, "Quit closes the app");
}

// ------------------------------------------------------------------------- import, runs

/// What the driver hands back after applying a file whose settings never agreed.
fn imported_from_another_device() -> Imported {
    Imported {
        settings: Settings {
            cap_speed: 1500,
            safety_notice: 0,
            ..Settings::default()
        },
        workouts: Vec::new(),
        devices: Vec::new(),
        runs_in_file: 0,
        runs_added: 0,
        runs_failed: 0,
        scope: crate::backup::Scope::Everything,
    }
}

#[test]
fn an_import_keeps_this_devices_agreement() {
    let mut rig = Rig::with(Settings::default(), Some(FLAGS), SimConfig::full_control());
    rig.import_ready = Ok(crate::model::data::Preview {
        file: "/x/fennecpace-data-20261209-073015.json".to_owned(),
        workouts: 0,
        devices: 0,
        runs: 0,
        scope: crate::backup::Scope::Everything,
    });
    rig.import_applied = Some(imported_from_another_device());
    rig.ui(UiIntent::ImportData);
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(rig.app.settings().cap_speed, 1500, "imported");
    assert_eq!(
        rig.app.settings().safety_notice,
        VERSION,
        "this device's own"
    );
    assert!(!shown(&rig));
    assert!(rig.commands.iter().any(
        |c| matches!(c, Command::SaveSettings(s) if s.cap_speed == 1500 && s.safety_notice == VERSION)
    ));
}

#[test]
fn an_agreement_in_an_imported_file_does_not_count_on_a_new_device() {
    // The other way round: a new device that never agreed takes nothing from the file.
    let mut app = App::new(Settings::default(), None);
    app.safety.due = false;
    app.data = crate::model::data::DataTransfer::new(Some(String::new()));
    let mut from_file = imported_from_another_device();
    from_file.settings.safety_notice = VERSION;
    app.handle(Input::Ui(UiIntent::ImportData));
    app.handle(Input::ImportReady(Ok(crate::model::data::Preview {
        file: "f".to_owned(),
        workouts: 0,
        devices: 0,
        runs: 0,
        scope: crate::backup::Scope::Everything,
    })));
    app.handle(Input::Ui(UiIntent::ConfirmImport));
    app.handle(Input::Imported(Ok(Box::new(from_file))));
    assert_eq!(app.settings().cap_speed, 1500, "imported");
    assert_eq!(app.settings().safety_notice, 0, "not taken from the file");
    assert!(
        App::new(app.settings().clone(), None)
            .view()
            .safety_notice
            .shown
    );
}

#[test]
fn never_during_a_run_and_stop_is_never_covered() {
    let mut rig = running_free();
    // Whatever would bring it back (a reload, an import refused during a run): not shown.
    rig.app.safety.due = true;
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::Free);
    assert!(!view.safety_notice.shown);
    // Stop goes through.
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert_eq!(rig.device.sim.state().speed, 0, "the belt stands");
}

#[test]
fn an_import_during_a_run_is_refused_and_brings_nothing_up() {
    let mut rig = running_free();
    rig.import_applied = Some(imported_from_another_device());
    rig.ui(UiIntent::ImportData);
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
    assert!(!shown(&rig));
    assert_eq!(rig.app.settings().safety_notice, VERSION);
}

#[test]
fn the_third_point_follows_check_my_treadmill() {
    let on = App::new(agreed(Settings::default()), None);
    assert_eq!(
        on.view().safety_notice.points[2],
        safety_notice::POINT_CHECK
    );
    let mut off = Settings::default();
    assert!(off.set_feature("machine-check", false));
    let off = App::new(agreed(off), None);
    assert_eq!(off.view().safety_notice.points[2], safety_notice::POINT_TRY);
}

#[test]
fn quit_is_offered_on_the_desktop_only() {
    let view = App::new(Settings::default(), None).view().safety_notice;
    if cfg!(target_os = "android") {
        assert!(view.quit.is_empty());
    } else {
        assert_eq!(view.quit, "Quit");
    }
}

#[test]
fn the_session_log_notes_it_shown_and_agreed_with_its_version() {
    use fennecpace_scan::runlog::Record;
    let recording = Settings {
        record_logs: true,
        ..Settings::default()
    };
    let mut app = App::new(recording, Some("simulated-treadmill,run-log"));
    app.handle(Input::ScanResult(Vec::new()));
    app.handle(Input::Ui(UiIntent::AgreeSafetyNotice));
    app.handle(Input::AgreementSaved(Ok(())));
    let texts: Vec<String> = app
        .take_notes()
        .into_iter()
        .filter_map(|r| match r {
            Record::Note(note) if note.text.starts_with("safety notice") => Some(note.text),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        [
            format!("safety notice version {VERSION} shown"),
            format!("safety notice version {VERSION} agreed"),
        ]
    );
}
