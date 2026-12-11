//! "Your data": the export command, the two-step import, and the rule that an import is
//! refused while a treadmill is connected or a run is open.

use fennecpace_core::session::UnixMillis;
use fennecpace_core::workout::model::{Workout, WorkoutId};
use fennecpace_sim::SimConfig;

use super::{Rig, running_free, secs};
use crate::backup::Imported;
use crate::model::App;
use crate::model::data::{Preview, REFUSED};
use crate::model::saved::{Learned, SavedDevice, SavedDevices};
use crate::model::settings::Settings;
use crate::model::types::{Command, FoundKind, Input, UiIntent};

fn device(id: &str, name: &str, at: u64) -> SavedDevice {
    SavedDevice {
        id: id.to_owned(),
        kind: FoundKind::Treadmill,
        name: name.to_owned(),
        last_used: UnixMillis(at),
        learned: Learned::default(),
    }
}

fn preview() -> Preview {
    Preview {
        file: "/home/x/Documents/fennecpace-data-20261209-073015.json".to_owned(),
        workouts: 1,
        devices: 2,
        runs: 3,
    }
}

/// What the driver hands back after applying a file.
fn imported(settings: Settings) -> Imported {
    Imported {
        settings,
        workouts: vec![Workout {
            id: WorkoutId::from_u128(0x500),
            name: "Hills".to_owned(),
            blocks: Vec::new(),
        }],
        devices: vec![device("a", "from the file", 1), device("c", "new", 2)],
        runs_in_file: 3,
        runs_added: 2,
        runs_failed: 0,
    }
}

/// A rig with no treadmill, a file waiting to be found, and two saved devices.
fn idle_rig(settings: Settings) -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(Settings::default(), Some("simulated-treadmill")).with_saved_devices(
        SavedDevices::from_list(vec![device("a", "mine", 5), device("b", "kept", 4)]),
    );
    rig.import_ready = Ok(preview());
    rig.import_applied = Some(imported(settings));
    rig
}

fn count(rig: &Rig, pick: fn(&Command) -> bool) -> usize {
    rig.commands.iter().filter(|c| pick(c)).count()
}

#[test]
fn export_hands_settings_workouts_and_devices_to_the_driver() {
    let mut rig = idle_rig(Settings::default());
    rig.ui(UiIntent::ExportData);
    let [
        Command::ExportData {
            settings, devices, ..
        },
    ] = rig.data_exports.as_slice()
    else {
        panic!("one export: {:?}", rig.data_exports);
    };
    assert_eq!(settings.cap_speed, Settings::default().cap_speed);
    assert_eq!(devices.len(), 2);
    let view = rig.view().data;
    assert!(view.ok && !view.busy);
    assert_eq!(view.message, "Saved as /somewhere/data.json");
}

#[test]
fn export_is_allowed_while_running() {
    let mut rig = running_free();
    rig.ui(UiIntent::ExportData);
    assert_eq!(rig.data_exports.len(), 1);
}

#[test]
fn import_shows_the_file_and_counts_before_writing() {
    let mut rig = idle_rig(Settings::default());
    rig.ui(UiIntent::ImportData);
    let view = rig.view().data;
    assert!(view.confirm_open);
    assert_eq!(view.confirm_file, preview().file);
    assert_eq!(view.confirm_counts, "1 workout, 2 devices, 3 runs");
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
    assert_eq!(count(&rig, |c| matches!(c, Command::SaveSettings(_))), 0);
}

#[test]
fn a_confirmed_import_replaces_settings_and_workouts_and_merges_devices() {
    let settings = Settings {
        cap_speed: 1200,
        ramp_rate: 50,
        ..Settings::default()
    };
    let mut rig = idle_rig(settings);
    rig.ui(UiIntent::ImportData);
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 1);
    assert_eq!(rig.view().settings.cap_speed, 1200);
    assert!(rig.commands.iter().any(
        |c| matches!(c, Command::SaveSettings(s) if s.cap_speed == 1200 && s.ramp_rate == 50)
    ));
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::SaveWorkouts(w) if w.len() == 1 && w[0].name == "Hills"))
    );
    let devices: Vec<(String, String)> = rig
        .app
        .saved_devices()
        .iter()
        .map(|d| (d.id.clone(), d.name.clone()))
        .collect();
    // The file's entry for "a" won (with its older last use); most recently used first.
    assert_eq!(
        devices,
        [
            ("b".to_owned(), "kept".to_owned()),
            ("c".to_owned(), "new".to_owned()),
            ("a".to_owned(), "from the file".to_owned()),
        ]
    );
    assert_eq!(rig.stored_devices.last().map(Vec::len), Some(3));
    let view = rig.view().data;
    assert!(view.ok && !view.confirm_open && !view.busy);
    assert!(
        view.message
            .starts_with("Imported 1 workout, 2 devices, 3 runs. 2 new runs added."),
        "{}",
        view.message
    );
}

#[test]
fn imported_caps_beyond_the_app_range_are_repaired_to_it() {
    // A file edited by hand: caps beyond the app range reach the model only repaired.
    let settings = Settings {
        cap_speed: u16::MAX,
        cap_incline: i16::MAX,
        ..Settings::default()
    };
    let mut rig = idle_rig(settings);
    rig.ui(UiIntent::ImportData);
    rig.ui(UiIntent::ConfirmImport);
    let view = rig.view().settings;
    assert_eq!((view.cap_speed, view.cap_incline), (2500, 400));
}

#[test]
fn imported_caps_above_the_machine_stay_as_imported_on_connect() {
    // 22.0 km/h and 20.0 %, for a faster machine than the simulator (20.0 km/h, 15.0 %). An
    // import is only possible with no treadmill connected, so the machine comes after it.
    let settings = Settings {
        cap_speed: 2200,
        cap_incline: 200,
        ..Settings::default()
    };
    let mut rig = idle_rig(settings);
    rig.ui(UiIntent::ImportData);
    rig.ui(UiIntent::ConfirmImport);
    rig.connect();
    let view = rig.view().settings;
    assert_eq!((view.cap_speed, view.cap_incline), (2200, 200));
    assert!(!rig.commands.iter().any(
        |c| matches!(c, Command::SaveSettings(s) if s.cap_speed != 2200 || s.cap_incline != 200)
    ));
    // What is written is still bounded by the machine.
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(2200));
    rig.advance(secs(40));
    assert_eq!(rig.sim_target(), 2000);
}

#[test]
fn cancel_lets_the_file_go_and_writes_nothing() {
    let mut rig = idle_rig(Settings::default());
    rig.ui(UiIntent::ImportData);
    rig.ui(UiIntent::CancelImport);
    assert_eq!(count(&rig, |c| matches!(c, Command::ForgetImport)), 1);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
    let view = rig.view().data;
    assert!(!view.confirm_open && view.message.is_empty());
}

#[test]
fn import_is_refused_while_a_treadmill_is_connected() {
    let mut rig = Rig::connected();
    rig.import_ready = Ok(preview());
    rig.ui(UiIntent::ImportData);
    assert_eq!(count(&rig, |c| matches!(c, Command::FindImport)), 0);
    let view = rig.view().data;
    assert!(!view.ok && !view.confirm_open);
    assert_eq!(view.message, REFUSED);
    // After disconnecting it is allowed.
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    rig.advance(secs(1));
    rig.ui(UiIntent::ImportData);
    assert!(rig.view().data.confirm_open);
}

#[test]
fn import_is_refused_during_a_run() {
    let mut rig = running_free();
    rig.import_ready = Ok(preview());
    let writes = rig.write_count();
    rig.ui(UiIntent::ImportData);
    assert_eq!(count(&rig, |c| matches!(c, Command::FindImport)), 0);
    assert_eq!(rig.view().data.message, REFUSED);
    assert_eq!(rig.write_count(), writes, "nothing sent to the belt");
}

#[test]
fn a_treadmill_connected_while_the_question_is_open_refuses_the_confirmation() {
    let mut rig = idle_rig(Settings {
        cap_speed: 900,
        ..Settings::default()
    });
    rig.ui(UiIntent::ImportData);
    assert!(rig.view().data.confirm_open);
    rig.connect();
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
    assert_eq!(count(&rig, |c| matches!(c, Command::ForgetImport)), 1);
    assert_ne!(rig.view().settings.cap_speed, 900);
    let view = rig.view().data;
    assert!(!view.confirm_open);
    assert_eq!(view.message, REFUSED);
}

#[test]
fn no_file_found_is_reported() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.ui(UiIntent::ImportData);
    let view = rig.view().data;
    assert!(!view.ok && !view.confirm_open && !view.busy);
    assert_eq!(view.message, "No data file found.");
}

#[test]
fn a_failed_apply_changes_nothing_in_the_model() {
    let mut rig = idle_rig(Settings::default());
    rig.import_applied = None;
    let before = rig.view().settings;
    rig.ui(UiIntent::ImportData);
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(rig.view().settings, before);
    assert_eq!(count(&rig, |c| matches!(c, Command::SaveSettings(_))), 0);
    assert_eq!(count(&rig, |c| matches!(c, Command::SaveWorkouts(_))), 0);
    assert_eq!(count(&rig, |c| matches!(c, Command::SaveDevices(_))), 0);
    assert_eq!(rig.view().data.message, "nothing to apply");
}

#[test]
fn without_a_place_to_import_from_the_import_is_not_offered() {
    let mut rig = idle_rig(Settings::default());
    rig.app = App::new(Settings::default(), None).with_data_import(None);
    assert!(!rig.view().data.import_available);
    rig.ui(UiIntent::ImportData);
    assert!(rig.commands.is_empty());
    assert!(!rig.view().data.confirm_open);
}

#[test]
fn the_import_row_says_what_the_platform_picker_does() {
    // Default: the desktop's newest data file.
    let mut rig = idle_rig(Settings::default());
    assert_eq!(
        rig.view().data.import_hint,
        crate::backup::pick::NEWEST_FILE_HINT
    );
    // A platform with its own picker says so.
    rig.app =
        App::new(Settings::default(), None).with_data_import(Some("Pick a data file.".to_owned()));
    assert!(rig.view().data.import_available);
    assert_eq!(rig.view().data.import_hint, "Pick a data file.");
    // No picker: nothing to say.
    rig.app = App::new(Settings::default(), None).with_data_import(None);
    assert_eq!(rig.view().data.import_hint, "");
}

#[test]
fn a_confirmation_without_a_waiting_file_does_nothing() {
    let mut rig = idle_rig(Settings::default());
    rig.ui(UiIntent::ConfirmImport);
    rig.ui(UiIntent::CancelImport);
    assert!(rig.commands.is_empty());
}

// --- a picker that answers later (Android) --------------------------------------------------

/// A rig whose picker is open after "Import": nothing answered yet.
fn picker_open() -> Rig {
    let mut rig = idle_rig(Settings::default());
    rig.import_later = true;
    rig.ui(UiIntent::ImportData);
    assert_eq!(count(&rig, |c| matches!(c, Command::FindImport)), 1);
    let view = rig.view().data;
    assert!(view.busy && !view.confirm_open);
    rig
}

#[test]
fn a_picked_file_answered_later_opens_the_same_confirmation() {
    let mut rig = picker_open();
    rig.input(Input::ImportReady(Ok(Preview {
        file: "My backup.json".to_owned(),
        ..preview()
    })));
    let view = rig.view().data;
    assert!(view.confirm_open && !view.busy);
    assert_eq!(view.confirm_file, "My backup.json");
    assert_eq!(view.confirm_counts, "1 workout, 2 devices, 3 runs");
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 1);
}

#[test]
fn a_cancelled_picker_changes_nothing_and_says_nothing() {
    let mut rig = picker_open();
    rig.input(Input::ImportCancelled);
    let view = rig.view().data;
    assert!(!view.busy && !view.confirm_open && view.message.is_empty());
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
    // The import can be started again.
    rig.ui(UiIntent::ImportData);
    assert_eq!(count(&rig, |c| matches!(c, Command::FindImport)), 2);
}

#[test]
fn a_cancel_without_an_open_picker_is_ignored() {
    let mut rig = idle_rig(Settings::default());
    rig.ui(UiIntent::ImportData);
    assert!(rig.view().data.confirm_open);
    rig.input(Input::ImportCancelled);
    assert!(rig.view().data.confirm_open, "the question stays open");
}

#[test]
fn an_unreadable_or_too_big_pick_is_shown_as_an_import_error() {
    let mut rig = picker_open();
    let why = "My backup.json cannot be imported: the file is too big (129 MB; at most 128 MB)";
    rig.input(Input::ImportReady(Err(why.to_owned())));
    let view = rig.view().data;
    assert!(!view.ok && !view.busy && !view.confirm_open);
    assert_eq!(view.message, why);
}

#[test]
fn a_treadmill_connected_while_the_picker_is_open_refuses_the_picked_file() {
    let mut rig = picker_open();
    rig.connect();
    rig.input(Input::ImportReady(Ok(preview())));
    assert_eq!(count(&rig, |c| matches!(c, Command::ForgetImport)), 1);
    let view = rig.view().data;
    assert!(!view.confirm_open && !view.busy);
    assert_eq!(view.message, REFUSED);
}
