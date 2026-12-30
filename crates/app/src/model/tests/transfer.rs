//! Device transfer: the send sheet with its codes and pages (turning by themselves or by hand), the receive sheet collecting the
//! codes of one set, the import that follows (settings and workouts replaced, runs and saved
//! devices untouched), the refusals, and the session log's notes.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Duration;

use fennecpace_core::session::UnixMillis;
use fennecpace_core::workout::model::Workout;
use fennecpace_scan::runlog::Record;
use fennecpace_sim::SimConfig;

use super::{Rig, agreed, running_free, secs};
use crate::backup::{Imported, Scope};
use crate::model::App;
use crate::model::FoundKind;
use crate::model::data::REFUSED;
use crate::model::saved::{Learned, SavedDevice, SavedDevices};
use crate::model::settings::Settings;
use crate::model::transfer::{
    BUSY, CAMERA_DENIED, CAMERA_DENIED_FOR_GOOD, CONFLICT, DAMAGED, NEW_SET, NO_SEND_IN_A_RUN,
    NOT_IN_A_CHECK, NOT_IN_A_RUN, SCANNER_FAILED, TIMED_OUT, TURN_EVERY,
};
use crate::model::types::{Command, Input, UiIntent, Units};
use crate::model::view::{Page, TransferReceive, TransferSend};
use crate::runlog::{Msg, Shared, Sink, Tap};
use crate::transfer::collect::TIME_OUT;
use crate::transfer::link::{LinkText, Part};
use crate::transfer::scan::{Closed, ScanAnswer, ScanEvent};
use crate::transfer::tests::sample_workouts;
use crate::transfer::{MAX_CODES, encode};

// No switch for the transfer: it is always there.
const FLAGS: &str = "simulated-treadmill";

/// These saved workouts.
fn rig_with(workouts: Vec<Workout>) -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(agreed(Settings::default()), Some(FLAGS)).with_workouts(workouts);
    rig
}

fn fresh() -> Rig {
    rig_with(Vec::new())
}

/// A rig made elsewhere (a run, a connection), its commands so far let go.
fn offered(mut rig: Rig) -> Rig {
    assert!(rig.view().transfer.receive_offered);
    rig.commands.clear();
    rig
}

fn open_link(rig: &mut Rig, text: &str) {
    rig.ui(UiIntent::OpenLink(LinkText::new(text)));
}

/// The links of another device's settings and workouts.
fn links(settings: &Settings, workouts: &[Workout]) -> Vec<String> {
    encode(settings, workouts)
        .expect("fits")
        .links
        .iter()
        .map(|l| l.expose().to_owned())
        .collect()
}

/// The sender's data: its own units and speed cap, and workouts for two codes.
fn sender() -> (Settings, Vec<Workout>) {
    let settings = Settings {
        units: Units::Imperial,
        cap_speed: 1450,
        ..Settings::default()
    };
    (settings, sample_workouts(80))
}

/// "Send to another device", then "Show codes" with "Everything" chosen.
fn show_codes(rig: &mut Rig) {
    rig.ui(UiIntent::SendToPhone);
    rig.ui(UiIntent::MakeCodes);
}

fn count(rig: &Rig, pick: fn(&Command) -> bool) -> usize {
    rig.commands.iter().filter(|c| pick(c)).count()
}

fn toast(rig: &Rig) -> (String, String) {
    let toasts = rig.view().notices.toasts;
    assert_eq!(toasts.len(), 1, "{toasts:?}");
    (toasts[0].title.clone(), toasts[0].message.clone())
}

// ------------------------------------------------------------------ sending

#[test]
fn the_send_sheet_pages_through_the_codes_within_their_bounds() {
    let mut rig = rig_with(sample_workouts(80));
    show_codes(&mut rig);
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Codes);
    assert_eq!((view.send_page, view.send_pages), (1, 2));
    assert!(view.send_link.expose().starts_with("fennecpace://data?1"));
    assert!(
        view.send_contents.contains("80 workouts"),
        "{}",
        view.send_contents
    );
    assert!(
        view.send_contents
            .contains("Runs and saved devices are not included")
    );
    let first = view.send_link.clone();

    rig.ui(UiIntent::NextCode);
    let view = rig.view().transfer;
    assert_eq!(view.send_page, 2);
    assert_ne!(view.send_link, first);
    rig.ui(UiIntent::NextCode);
    assert_eq!(rig.view().transfer.send_page, 2, "no page past the last");
    rig.ui(UiIntent::PreviousCode);
    rig.ui(UiIntent::PreviousCode);
    let view = rig.view().transfer;
    assert_eq!(view.send_page, 1, "no page before the first");
    assert_eq!(view.send_link, first);

    rig.ui(UiIntent::CloseSend);
    assert_eq!(rig.view().transfer.send, TransferSend::Closed);
    assert!(rig.commands.is_empty(), "nothing is asked of the driver");
}

#[test]
fn settings_alone_are_one_code() {
    let mut rig = fresh();
    show_codes(&mut rig);
    let view = rig.view().transfer;
    assert_eq!((view.send_page, view.send_pages), (1, 1));
    assert!(
        view.send_contents.contains("no workouts"),
        "{}",
        view.send_contents
    );
}

#[test]
fn too_much_for_the_codes_points_to_the_file_and_can_leave_the_workouts_out() {
    let mut rig = rig_with(sample_workouts(600));
    show_codes(&mut rig);
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::TooMuch);
    assert!(view.send_link.is_empty(), "no code is shown");
    assert!(
        view.send_message.contains("Export my data"),
        "{}",
        view.send_message
    );
    assert!(
        view.send_message.contains(&format!("at most {MAX_CODES}")),
        "{}",
        view.send_message
    );
    assert!(view.send_can_leave_out);

    rig.ui(UiIntent::SendWithoutWorkouts);
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Codes);
    assert_eq!(view.send_pages, 1);
    assert!(
        view.send_contents.contains("workouts left out"),
        "{}",
        view.send_contents
    );
}

#[test]
fn without_workouts_is_only_offered_when_there_is_too_much() {
    let mut rig = rig_with(sample_workouts(3));
    show_codes(&mut rig);
    rig.ui(UiIntent::SendWithoutWorkouts);
    assert!(rig.view().transfer.send_contents.contains("3 workouts"));
}

#[test]
fn nothing_is_sent_during_a_run() {
    let mut rig = offered(running_free());
    show_codes(&mut rig);
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Failed);
    assert_eq!(view.send_message, NO_SEND_IN_A_RUN);
}

#[test]
fn both_rows_work_without_any_switch() {
    // No feature named at all: the rows are there and do what they say.
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(agreed(Settings::default()), None).with_workouts(sample_workouts(3));
    let view = rig.view().transfer;
    assert!(view.send_offered && view.receive_offered);
    show_codes(&mut rig);
    assert_eq!(rig.view().transfer.send, TransferSend::Codes);
    rig.ui(UiIntent::CloseSend);

    let (settings, workouts) = sender();
    open_link(&mut rig, &links(&settings, &workouts)[0]);
    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Open);
    assert_eq!(view.transfer.receive_have, 1);
    assert!(view.notices.toasts.is_empty(), "{:?}", view.notices.toasts);
}

#[test]
fn an_old_settings_file_with_the_switch_on_loads_and_changes_nothing() {
    // Written while the transfer was experimental and switched on: its key is in the list.
    let text = r#"{"units":"imperial","features":["phone-transfer","simulated-treadmill"]}"#;
    let settings = crate::persist::settings_from_text(text).expect("an old file loads");
    assert_eq!(
        settings.units,
        Units::Imperial,
        "the rest of the file is read"
    );
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(agreed(settings), None);
    let view = rig.view();
    assert!(view.transfer.send_offered && view.transfer.receive_offered);
    assert!(
        view.settings
            .features
            .iter()
            .chain(&view.settings.developer_features)
            .all(|f| f.key != "phone-transfer"),
        "no switch for it in Settings"
    );
    show_codes(&mut rig);
    assert_eq!(rig.view().transfer.send, TransferSend::Codes);
}

// ------------------------------------------------------------------ pages turning by themselves

/// Saved workouts for a set of at least three codes.
fn three_codes() -> Rig {
    let mut n = 80;
    while encode(&Settings::default(), &sample_workouts(n))
        .expect("fits")
        .links
        .len()
        < 3
    {
        n += 20;
    }
    let mut rig = rig_with(sample_workouts(n));
    show_codes(&mut rig);
    let view = rig.view().transfer;
    assert!(view.send_pages >= 3, "{}", view.send_pages);
    rig
}

fn page(rig: &Rig) -> i32 {
    rig.view().transfer.send_page
}

#[test]
fn the_pages_turn_by_themselves_and_wrap_from_the_last_to_the_first() {
    let mut rig = three_codes();
    let pages = rig.view().transfer.send_pages;
    let view = rig.view().transfer;
    assert!(view.send_can_turn && view.send_turning);
    assert_eq!(page(&rig), 1);

    rig.tick_model(TURN_EVERY - Duration::from_millis(100));
    assert_eq!(page(&rig), 1, "not before its time");
    rig.tick_model(Duration::from_millis(100));
    assert_eq!(page(&rig), 2);

    for expected in 3..=pages {
        rig.tick_model(TURN_EVERY);
        assert_eq!(page(&rig), expected);
    }
    // After the last comes the first, and on it goes.
    rig.tick_model(TURN_EVERY);
    assert_eq!(page(&rig), 1);
    rig.tick_model(TURN_EVERY);
    assert_eq!(page(&rig), 2);
    assert!(rig.commands.is_empty(), "nothing is asked of the driver");
}

#[test]
fn a_late_tick_turns_one_page_only() {
    let mut rig = three_codes();
    rig.tick_model(TURN_EVERY * 5);
    assert_eq!(page(&rig), 2, "no code is skipped");
}

#[test]
fn with_one_code_nothing_turns() {
    let mut rig = fresh();
    show_codes(&mut rig);
    let view = rig.view().transfer;
    assert_eq!(view.send_pages, 1);
    assert!(!view.send_can_turn && !view.send_turning);
    rig.ui(UiIntent::TurnCodes(true));
    rig.tick_model(TURN_EVERY * 3);
    let view = rig.view().transfer;
    assert_eq!(view.send_page, 1);
    assert!(!view.send_turning);
}

#[test]
fn next_and_back_by_hand_go_there_and_stop_the_turning() {
    let mut rig = three_codes();
    rig.ui(UiIntent::NextCode);
    let view = rig.view().transfer;
    assert_eq!(view.send_page, 2);
    assert!(!view.send_turning, "the user took over");
    assert!(view.send_can_turn, "it can be switched on again");
    rig.tick_model(TURN_EVERY * 4);
    assert_eq!(page(&rig), 2, "stays where the user put it");

    let mut rig = three_codes();
    rig.tick_model(TURN_EVERY);
    assert_eq!(page(&rig), 2);
    rig.ui(UiIntent::PreviousCode);
    assert_eq!(page(&rig), 1);
    assert!(!rig.view().transfer.send_turning);
    rig.tick_model(TURN_EVERY * 4);
    assert_eq!(page(&rig), 1);
}

#[test]
fn next_by_hand_still_stops_at_the_last_page() {
    let mut rig = three_codes();
    let pages = rig.view().transfer.send_pages;
    for _ in 0..pages + 2 {
        rig.ui(UiIntent::NextCode);
    }
    assert_eq!(page(&rig), pages);
}

#[test]
fn switched_on_again_the_turning_goes_on_from_the_page_shown() {
    let mut rig = three_codes();
    rig.ui(UiIntent::NextCode);
    rig.ui(UiIntent::NextCode);
    assert_eq!(page(&rig), 3);
    rig.ui(UiIntent::TurnCodes(true));
    assert!(rig.view().transfer.send_turning);
    rig.tick_model(TURN_EVERY - Duration::from_millis(100));
    assert_eq!(page(&rig), 3, "the page shown stays a full turn");
    rig.tick_model(Duration::from_millis(100));
    let pages = rig.view().transfer.send_pages;
    assert_eq!(page(&rig), if pages > 3 { 4 } else { 1 });

    rig.ui(UiIntent::TurnCodes(false));
    let shown = page(&rig);
    rig.tick_model(TURN_EVERY * 3);
    assert_eq!(page(&rig), shown, "switched off, nothing turns");
}

#[test]
fn closing_the_sheet_stops_the_turning_and_it_opens_turning_every_time() {
    let mut rig = three_codes();
    rig.ui(UiIntent::TurnCodes(false));
    rig.ui(UiIntent::CloseSend);
    rig.tick_model(TURN_EVERY * 3);
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Closed);
    assert!(!view.send_turning, "nothing turns behind a closed sheet");
    assert!(rig.commands.is_empty());

    // Opened again: on the first page, turning, though it was switched off before.
    show_codes(&mut rig);
    let view = rig.view().transfer;
    assert_eq!(view.send_page, 1);
    assert!(view.send_turning);
    rig.tick_model(TURN_EVERY);
    assert_eq!(page(&rig), 2);
}

#[test]
fn the_settings_alone_after_too_much_turn_as_well_when_they_need_several_codes() {
    // "Send without workouts" opens codes as the row does: turning where there are several.
    let mut rig = rig_with(sample_workouts(600));
    show_codes(&mut rig);
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::TooMuch);
    assert!(!view.send_can_turn && !view.send_turning);
    rig.ui(UiIntent::SendWithoutWorkouts);
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Codes);
    assert_eq!(view.send_turning, view.send_pages > 1);
}

// ------------------------------------------------------------------ receiving

#[test]
fn codes_in_any_order_lead_to_the_partial_import_and_leave_devices_alone() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    assert_eq!(codes.len(), 2);
    let own_devices = SavedDevices::from_list(vec![SavedDevice {
        id: "tm-9".to_owned(),
        kind: FoundKind::Treadmill,
        name: "Mine".to_owned(),
        last_used: UnixMillis(1_796_774_400_000),
        learned: Learned::default(),
    }]);
    let mut rig = rig_with(sample_workouts(2));
    rig.app = rig.app.with_saved_devices(own_devices.clone());
    rig.app.settings.hr_sensor = Some("my-strap".to_owned());
    rig.app.settings.pin_app = true;
    rig.app.settings.gentle_stop_speed = 150;
    rig.app.settings.incline_step = 10;

    // The last code first, from outside: the sheet opens with one slot of two ticked.
    open_link(&mut rig, &codes[1]);
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Open);
    assert_eq!(view.receive_slots, [false, true]);
    assert_eq!((view.receive_have, view.receive_count), (1, 2));
    assert_eq!(view.receive_message, "");
    // The same code again changes nothing but the line.
    open_link(&mut rig, &codes[1]);
    let view = rig.view().transfer;
    assert_eq!(view.receive_slots, [false, true]);
    assert_eq!(view.receive_message, "Code 2 was scanned already.");
    assert!(rig.commands.is_empty());

    // The first code completes the set; it is read and confirmed like a file.
    open_link(&mut rig, &codes[0]);
    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Closed);
    assert_eq!(count(&rig, |c| matches!(c, Command::ReadCodes(_))), 1);
    assert_eq!(view.nav.page, Page::Settings);
    assert!(view.data.confirm_open);
    assert!(view.data.confirm_partial);
    assert_eq!(view.data.confirm_counts, "80 workouts");
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);

    // "Import": what the driver's `backup::apply` gives back for these codes.
    let data = rig.codes_read.clone().expect("read");
    assert_eq!(data.scope, Scope::SettingsAndWorkouts);
    rig.import_applied = Some(Imported {
        settings: data.settings,
        workouts: data.workouts,
        devices: Vec::new(),
        runs_in_file: 0,
        runs_added: 0,
        runs_failed: 0,
        scope: Scope::SettingsAndWorkouts,
    });
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 1);
    let app = &rig.app;
    assert_eq!(app.settings.units, Units::Imperial);
    assert_eq!(app.settings.cap_speed, 1450);
    assert!(app.settings.pin_app, "this device's choice stays");
    assert_eq!(app.settings.gentle_stop_speed, 150, "this device's");
    assert_eq!(app.settings.incline_step, 10, "this device's");
    assert_eq!(
        app.settings.hr_sensor.as_deref(),
        Some("my-strap"),
        "this device's"
    );
    assert_eq!(app.catalogue.saved(), workouts.as_slice());
    assert_eq!(app.saved.list(), own_devices.list(), "devices untouched");
    let message = rig.view().data.message;
    assert!(
        message.contains("Runs and saved devices were not changed"),
        "{message}"
    );
}

#[test]
fn the_receive_row_opens_the_sheet_and_a_pasted_link_counts_like_a_scan() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let mut rig = fresh();
    rig.ui(UiIntent::ReceiveData);
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Open);
    assert!(view.receive_slots.is_empty());

    open_link(&mut rig, &codes[0].to_lowercase());
    assert_eq!(rig.view().transfer.receive_slots, [true, false]);
    // A paste that is no link is said in the sheet and costs nothing.
    open_link(&mut rig, "hello");
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Open);
    assert!(
        view.receive_message.contains("not a code"),
        "{}",
        view.receive_message
    );
    assert_eq!(view.receive_slots, [true, false]);
    assert!(rig.view().notices.toasts.is_empty());

    rig.ui(UiIntent::CloseReceive);
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Closed);
    assert!(view.receive_slots.is_empty(), "the codes go with the sheet");
}

#[test]
fn a_code_of_another_set_starts_over_and_says_so() {
    let (settings, workouts) = sender();
    let first = links(&settings, &workouts);
    let second = links(&Settings::default(), &sample_workouts(81));
    let mut rig = fresh();
    open_link(&mut rig, &first[0]);
    open_link(&mut rig, &second[1]);
    let view = rig.view().transfer;
    assert_eq!(view.receive_slots, [false, true]);
    assert_eq!(view.receive_message, NEW_SET);
}

#[test]
fn a_half_set_is_let_go_after_the_time_out() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let mut rig = fresh();
    open_link(&mut rig, &codes[0]);
    rig.tick_model(TIME_OUT - secs(1));
    assert_eq!(rig.view().transfer.receive, TransferReceive::Open);
    rig.tick_model(secs(1));
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Failed);
    assert_eq!(view.receive_message, TIMED_OUT);
    assert!(view.receive_slots.is_empty());
}

#[test]
fn codes_that_do_not_fit_together_are_refused() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let mut part = Part::parse(&codes[1]).expect("a link");
    part.bytes[10] ^= 1;
    let damaged = part.to_text().expose().to_owned();

    let mut rig = fresh();
    open_link(&mut rig, &codes[0]);
    open_link(&mut rig, &damaged);
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Failed);
    assert_eq!(view.receive_message, DAMAGED);
    assert!(rig.commands.is_empty(), "nothing is read");

    // The same part twice with other content.
    let mut again = fresh();
    open_link(&mut again, &codes[1]);
    open_link(&mut again, &damaged);
    let view = again.view().transfer;
    assert_eq!(view.receive, TransferReceive::Failed);
    assert_eq!(view.receive_message, CONFLICT);
}

#[test]
fn a_link_of_the_old_network_transfer_says_both_need_the_current_version() {
    let mut rig = fresh();
    open_link(
        &mut rig,
        "fennecpace://receive?v=1&a=192.168.1.20:47231&k=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
    );
    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    let (title, message) = toast(&rig);
    assert_eq!(title, "Data not received");
    assert!(message.contains("older FennecPace"), "{message}");
    assert!(message.contains("both devices"), "{message}");
    assert!(rig.commands.is_empty(), "it connects nowhere");
}

#[test]
fn closing_while_the_set_is_read_lets_the_answer_go() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let mut rig = fresh();
    open_link(&mut rig, &codes[0]);
    // The answer of the driver comes after the sheet closed.
    rig.app.handle(Input::Ui(UiIntent::OpenLink(LinkText::new(
        codes[1].clone(),
    ))));
    assert_eq!(rig.view().transfer.receive, TransferReceive::Reading);
    rig.ui(UiIntent::CloseReceive);
    rig.commands.clear();
    rig.input(Input::CodesRead(Err("late".to_owned())));
    let preview = crate::model::data::Preview {
        file: "the codes you scanned".to_owned(),
        workouts: 1,
        devices: 0,
        runs: 0,
        scope: Scope::SettingsAndWorkouts,
    };
    rig.input(Input::CodesRead(Ok(
        crate::model::transfer::Received::Everything(preview),
    )));
    assert!(!rig.view().data.confirm_open);
    assert_eq!(count(&rig, |c| matches!(c, Command::ForgetImport)), 1);
}

// ------------------------------------------------------------------ refusals

#[test]
fn a_code_during_a_run_is_refused_and_covers_nothing() {
    let (settings, workouts) = sender();
    let mut rig = offered(running_free());
    let writes = rig.write_count();
    open_link(&mut rig, &links(&settings, &workouts)[0]);
    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Closed, "no sheet");
    assert!(
        view.notices
            .toasts
            .iter()
            .any(|t| t.title == "Data not received" && t.message == NOT_IN_A_RUN),
        "{:?}",
        view.notices.toasts
    );
    assert_eq!(rig.write_count(), writes, "nothing sent to the belt");
}

#[test]
fn a_code_during_a_check_or_with_a_treadmill_connected_is_refused() {
    let (settings, workouts) = sender();
    let code = links(&settings, &workouts)[0].clone();

    let mut rig = offered(Rig::new(SimConfig::full_control()));
    rig.ui(UiIntent::CheckDevice("simulator".to_owned()));
    assert!(rig.view().check.open);
    rig.commands.clear();
    open_link(&mut rig, &code);
    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    assert_eq!(toast(&rig).1, NOT_IN_A_CHECK);

    let mut rig = offered(Rig::connected());
    open_link(&mut rig, &code);
    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    let (title, message) = toast(&rig);
    assert_eq!(title, "Disconnect the treadmill first");
    assert_eq!(message, REFUSED);
}

#[test]
fn a_treadmill_connected_while_collecting_ends_the_collection() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let mut rig = offered(Rig::new(SimConfig::full_control()));
    open_link(&mut rig, &codes[0]);
    rig.connect();
    open_link(&mut rig, &codes[1]);
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Failed);
    assert_eq!(view.receive_title, "Disconnect the treadmill first");
    assert_eq!(view.receive_message, REFUSED);
    assert!(view.receive_slots.is_empty());
    assert_eq!(count(&rig, |c| matches!(c, Command::ReadCodes(_))), 0);
}

#[test]
fn a_code_while_the_send_sheet_is_open_is_refused() {
    let (settings, workouts) = sender();
    let mut rig = fresh();
    show_codes(&mut rig);
    open_link(&mut rig, &links(&settings, &workouts)[0]);
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Codes);
    assert_eq!(view.receive, TransferReceive::Closed);
    assert_eq!(toast(&rig).1, BUSY);
}

// ------------------------------------------------------------------ session log

/// A rig that records its session log, and the log's phone transfer notes.
fn logging_rig(workouts: Vec<Workout>) -> (Rig, Receiver<Msg>) {
    let (records, incoming) = sync_channel(100_000);
    let mut sink = Some(Sink {
        records,
        shared: Arc::new(Shared::default()),
        done: None,
    });
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(
        agreed(Settings {
            record_logs: true,
            ..Settings::default()
        }),
        Some("simulated-treadmill,run-log"),
    )
    .with_workouts(workouts);
    rig.tap = Tap::new(Box::new(move || sink.take()));
    (rig, incoming)
}

fn notes(incoming: &Receiver<Msg>) -> Vec<String> {
    incoming
        .try_iter()
        .filter_map(|msg| match msg {
            Msg::Record {
                record: Record::Note(note),
                ..
            } if note.text.starts_with("phone transfer") => Some(note.text),
            _ => None,
        })
        .collect()
}

#[test]
fn every_step_leaves_a_note_and_no_note_holds_the_data() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let set = &codes[0][19..27].to_lowercase();

    let (mut rig, incoming) = logging_rig(sample_workouts(80));
    show_codes(&mut rig);
    rig.ui(UiIntent::CloseSend);
    open_link(&mut rig, &codes[1]);
    open_link(&mut rig, &codes[1]);
    open_link(&mut rig, "https://example.com/");
    open_link(&mut rig, &codes[0]);
    rig.ui(UiIntent::ConfirmImport);
    let notes = notes(&incoming);
    let expect = [
        "codes made: set ".to_owned(),
        format!("link opened: set {set}, code 2 of 2: accepted, 1 of 2 there"),
        format!("link opened: set {set}, code 2 of 2: repeated"),
        "link refused (20 bytes): not a link of the app".to_owned(),
        format!("link opened: set {set}, code 1 of 2: accepted; set complete, 2 codes"),
        "import offered: settings and 80 workouts".to_owned(),
        "import confirmed".to_owned(),
    ];
    assert_eq!(notes.len(), expect.len(), "{notes:#?}");
    for (note, start) in notes.iter().zip(&expect) {
        assert!(note.contains(start.as_str()), "{note} / {start}");
    }
    assert!(
        notes[0].contains("2 codes") && notes[0].contains("80 workouts"),
        "{}",
        notes[0]
    );
    // Never the data: no stretch of a code's payload is in any note.
    for code in &codes {
        let payload = &code[29..60];
        assert!(notes.iter().all(|n| !n.contains(payload)), "{notes:#?}");
    }
}

#[test]
fn a_declined_import_and_a_dropped_set_are_noted() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let (mut rig, incoming) = logging_rig(Vec::new());
    open_link(&mut rig, &codes[0]);
    rig.ui(UiIntent::CloseReceive);
    open_link(&mut rig, &codes[0]);
    open_link(&mut rig, &codes[1]);
    rig.ui(UiIntent::CancelImport);
    let notes = notes(&incoming);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("dropped with 1 of 2 codes: the sheet was closed")),
        "{notes:#?}"
    );
    assert_eq!(
        notes.last().map(String::as_str),
        Some("phone transfer: import declined")
    );
}

// ------------------------------------------------------------------ scanning in the app

/// A rig with the feature on and the platform's scanner.
fn scanning(mut rig: Rig) -> Rig {
    rig.app = rig.app.with_code_scanner(true);
    rig
}

fn scan(rig: &mut Rig, text: &str) -> ScanAnswer {
    rig.commands.clear();
    rig.ui(UiIntent::ScannedLink(LinkText::new(text)));
    let answers: Vec<ScanAnswer> = rig
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::ScanAnswer(answer) => Some(answer.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(answers.len(), 1, "one answer a code: {answers:?}");
    answers[0].clone()
}

fn scanner_asked(rig: &Rig) -> usize {
    count(rig, |c| matches!(c, Command::OpenScanner))
}

#[test]
fn scan_codes_is_offered_only_where_the_platform_scans() {
    let with = scanning(fresh());
    assert!(with.view().transfer.scan_offered);

    let mut without = fresh();
    assert!(without.view().transfer.receive_offered);
    assert!(!without.view().transfer.scan_offered);
    // Not offered, so not opened either.
    without.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&without), 0);
}

#[test]
fn scan_codes_opens_the_scanner_from_the_row_and_from_the_open_sheet() {
    let mut rig = scanning(fresh());
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 1);
    assert_eq!(
        rig.view().transfer.receive,
        TransferReceive::Closed,
        "no sheet yet"
    );

    rig.commands.clear();
    rig.ui(UiIntent::ReceiveData);
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 1);
    assert_eq!(rig.view().transfer.receive, TransferReceive::Open);

    // Not over the send sheet.
    let mut sending = scanning(fresh());
    show_codes(&mut sending);
    sending.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&sending), 0);
}

#[test]
fn scan_codes_is_refused_before_the_camera_opens_during_a_run() {
    let mut rig = scanning(offered(running_free()));
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 0);
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Failed);
    assert_eq!(view.receive_message, NOT_IN_A_RUN);
}

#[test]
fn scan_codes_is_refused_before_the_camera_opens_during_a_check() {
    let mut rig = scanning(offered(Rig::new(SimConfig::full_control())));
    rig.ui(UiIntent::CheckDevice("simulator".to_owned()));
    assert!(rig.view().check.open);
    rig.commands.clear();
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 0);
    assert_eq!(rig.view().transfer.receive_message, NOT_IN_A_CHECK);
}

#[test]
fn scan_codes_is_refused_before_the_camera_opens_with_a_treadmill_connected() {
    let mut rig = scanning(offered(Rig::connected()));
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 0);
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Failed);
    assert_eq!(view.receive_message, REFUSED);
}

#[test]
fn the_scanner_is_told_what_the_collector_made_of_each_code() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let mut rig = scanning(fresh());

    let answer = scan(&mut rig, &codes[1]);
    assert_eq!(
        answer,
        ScanAnswer {
            line: "1 of 2 scanned".to_owned(),
            finish: false
        }
    );
    assert_eq!(rig.view().transfer.receive_slots, [false, true]);

    // Seen again (the sender's pages came round): no mistake, only the count, and the
    // sheet behind the scanner says nothing either.
    let answer = scan(&mut rig, &codes[1]);
    assert_eq!(
        answer,
        ScanAnswer {
            line: "1 of 2 scanned".to_owned(),
            finish: false
        }
    );
    assert_eq!(rig.view().transfer.receive_message, "");

    // A code of the app's scheme that is no good: why, in the scanner, and it stays open.
    let answer = scan(&mut rig, "fennecpace://data?1%%%");
    assert!(!answer.finish);
    assert!(answer.line.contains("not a code"), "{}", answer.line);
    assert_eq!(rig.view().transfer.receive_slots, [false, true]);

    let answer = scan(&mut rig, &codes[0]);
    assert_eq!(
        answer,
        ScanAnswer {
            line: "All 2 scanned".to_owned(),
            finish: true
        }
    );
    assert_eq!(count(&rig, |c| matches!(c, Command::ReadCodes(_))), 1);
    let view = rig.view();
    assert!(view.data.confirm_open, "the import's own sheet follows");
    assert_eq!(view.nav.page, Page::Settings);
    assert!(view.notices.toasts.is_empty(), "{:?}", view.notices.toasts);
}

#[test]
fn a_scanned_code_of_another_set_says_that_the_codes_before_were_let_go() {
    let (settings, workouts) = sender();
    let first = links(&settings, &workouts);
    let second = links(&Settings::default(), &sample_workouts(81));
    let mut rig = scanning(fresh());
    scan(&mut rig, &first[0]);
    let answer = scan(&mut rig, &second[1]);
    assert_eq!(answer.line, format!("1 of 2 scanned. {NEW_SET}"));
    assert!(!answer.finish);
}

#[test]
fn scanned_codes_that_do_not_fit_together_are_said_in_the_scanner_which_stays_open() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let mut part = Part::parse(&codes[1]).expect("a link");
    part.bytes[10] ^= 1;
    let damaged = part.to_text().expose().to_owned();

    let mut rig = scanning(fresh());
    scan(&mut rig, &codes[0]);
    assert_eq!(
        scan(&mut rig, &damaged),
        ScanAnswer {
            line: DAMAGED.to_owned(),
            finish: false
        }
    );

    let mut again = scanning(fresh());
    scan(&mut again, &codes[1]);
    assert_eq!(
        scan(&mut again, &damaged),
        ScanAnswer {
            line: CONFLICT.to_owned(),
            finish: false
        }
    );
    // The set can be scanned again from the start without leaving the scanner.
    assert_eq!(scan(&mut again, &codes[1]).line, "1 of 2 scanned");
    assert_eq!(scan(&mut again, &codes[0]).line, "All 2 scanned");
}

#[test]
fn a_scanned_code_that_cannot_be_received_now_closes_the_scanner_and_the_app_says_why() {
    let (settings, workouts) = sender();
    let mut rig = scanning(offered(Rig::connected()));
    let answer = scan(&mut rig, &links(&settings, &workouts)[0]);
    assert_eq!(
        answer,
        ScanAnswer {
            line: REFUSED.to_owned(),
            finish: true
        }
    );
    assert_eq!(toast(&rig).1, REFUSED);
    assert_eq!(count(&rig, |c| matches!(c, Command::ReadCodes(_))), 0);
}

#[test]
fn a_set_can_be_scanned_partly_with_the_camera_app_and_partly_in_the_app() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);

    // The camera app first, the scanner last.
    let mut rig = scanning(fresh());
    open_link(&mut rig, &codes[0]);
    assert_eq!(rig.view().transfer.receive_slots, [true, false]);
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 1, "from the open sheet");
    assert_eq!(scan(&mut rig, &codes[1]).line, "All 2 scanned");
    assert!(rig.view().data.confirm_open);
    let data = rig.codes_read.clone().expect("read");
    assert_eq!(data.workouts, workouts);

    // The scanner first, the camera app last; the scanner was closed in between.
    let mut rig = scanning(fresh());
    scan(&mut rig, &codes[1]);
    rig.ui(UiIntent::Scanner(ScanEvent::Closed(Closed::Cancelled)));
    assert_eq!(rig.view().transfer.receive, TransferReceive::Open);
    open_link(&mut rig, &codes[0]);
    assert_eq!(count(&rig, |c| matches!(c, Command::ReadCodes(_))), 1);
    assert!(rig.view().data.confirm_open);
}

#[test]
fn a_refused_camera_points_to_the_phones_camera_app() {
    let mut rig = scanning(fresh());
    rig.ui(UiIntent::Scanner(ScanEvent::Denied { for_good: false }));
    let (title, message) = toast(&rig);
    assert_eq!(title, "Camera not allowed");
    assert_eq!(message, CAMERA_DENIED);
    assert!(message.contains("camera app"));

    let mut rig = scanning(fresh());
    rig.ui(UiIntent::Scanner(ScanEvent::Denied { for_good: true }));
    let message = toast(&rig).1;
    assert_eq!(message, CAMERA_DENIED_FOR_GOOD);
    assert!(message.starts_with(CAMERA_DENIED.split(':').next().unwrap_or_default()));
    assert!(
        message.contains("Settings, Apps, FennecPace, Permissions"),
        "{message}"
    );
}

#[test]
fn a_camera_that_fails_is_said_and_an_ordinary_close_is_not() {
    let mut rig = scanning(fresh());
    rig.ui(UiIntent::Scanner(ScanEvent::Failed(
        "no activity".to_owned(),
    )));
    assert_eq!(toast(&rig).1, SCANNER_FAILED);

    let mut rig = scanning(fresh());
    rig.ui(UiIntent::Scanner(ScanEvent::Closed(Closed::CameraFailed)));
    assert_eq!(toast(&rig).1, SCANNER_FAILED);

    let mut rig = scanning(fresh());
    rig.ui(UiIntent::Scanner(ScanEvent::Opened));
    for why in [Closed::Cancelled, Closed::Back, Closed::Finished] {
        rig.ui(UiIntent::Scanner(ScanEvent::Closed(why)));
    }
    assert!(rig.view().notices.toasts.is_empty());
}

#[test]
fn the_scanner_leaves_its_notes_once_each_and_never_the_data() {
    let (settings, workouts) = sender();
    let codes = links(&settings, &workouts);
    let set = &codes[0][19..27].to_lowercase();

    let (rig, incoming) = logging_rig(Vec::new());
    let mut rig = scanning(rig);
    rig.ui(UiIntent::Scanner(ScanEvent::Denied { for_good: false }));
    rig.ui(UiIntent::Scanner(ScanEvent::Denied { for_good: true }));
    rig.ui(UiIntent::ScanCodes);
    rig.ui(UiIntent::Scanner(ScanEvent::Opened));
    scan(&mut rig, &codes[1]);
    scan(&mut rig, &codes[1]);
    scan(&mut rig, "fennecpace://data?1%%%");
    rig.ui(UiIntent::Scanner(ScanEvent::Closed(Closed::Back)));
    open_link(&mut rig, &codes[0]);
    let notes = notes(&incoming);
    let expect = [
        "scanner not opened: camera permission refused".to_owned(),
        "scanner not opened: camera permission refused, not to be asked again".to_owned(),
        "scanner opened".to_owned(),
        format!("code scanned in the app: set {set}, code 2 of 2: accepted, 1 of 2 there"),
        format!("code scanned in the app: set {set}, code 2 of 2: repeated"),
        "scanned code refused (22 bytes): malformed".to_owned(),
        "scanner closed: Back".to_owned(),
        format!("link opened: set {set}, code 1 of 2: accepted; set complete, 2 codes"),
        "import offered: settings and 80 workouts".to_owned(),
    ];
    assert_eq!(notes.len(), expect.len(), "{notes:#?}");
    for (note, want) in notes.iter().zip(&expect) {
        assert!(note.contains(want.as_str()), "{note} / {want}");
    }
    for code in &codes {
        let payload = &code[29..60];
        assert!(notes.iter().all(|n| !n.contains(payload)), "{notes:#?}");
    }
}

#[test]
fn a_refused_scan_codes_is_noted() {
    let (rig, incoming) = logging_rig(Vec::new());
    let mut rig = scanning(rig);
    rig.connect();
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 0);
    let notes = notes(&incoming);
    assert!(
        notes
            .iter()
            .any(|n| n.ends_with("scanner not opened: receiving is not possible now")),
        "{notes:#?}"
    );
}

// ------------------------------------------------------------------ a computer's scanner

#[test]
fn a_computers_scanner_is_offered_while_a_camera_is_listed() {
    let mut rig = fresh();
    assert!(!rig.view().transfer.scan_offered, "none at start");
    rig.ui(UiIntent::Scanner(ScanEvent::Available(true)));
    assert!(rig.view().transfer.scan_offered);
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 1);
    rig.ui(UiIntent::Scanner(ScanEvent::Available(false)));
    assert!(!rig.view().transfer.scan_offered, "unplugged");
    rig.commands.clear();
    rig.ui(UiIntent::ScanCodes);
    assert_eq!(scanner_asked(&rig), 0);
}

#[test]
fn the_receive_sheet_asks_again_for_a_camera_and_a_refused_one_does_not() {
    let mut rig = fresh();
    rig.ui(UiIntent::ReceiveData);
    assert_eq!(count(&rig, |c| matches!(c, Command::RecheckScanner)), 1);
    let mut refused = offered(Rig::connected());
    refused.ui(UiIntent::ReceiveData);
    assert_eq!(count(&refused, |c| matches!(c, Command::RecheckScanner)), 0);
}

#[test]
fn a_computers_scanner_says_its_trouble_itself_and_the_log_notes_camera_and_trouble() {
    let (rig, incoming) = logging_rig(Vec::new());
    let mut rig = scanning(rig);
    rig.ui(UiIntent::ScanCodes);
    rig.ui(UiIntent::Scanner(ScanEvent::Opened));
    rig.ui(UiIntent::Scanner(ScanEvent::Started {
        camera: "USB Webcam".to_owned(),
        width: 1280,
        height: 720,
    }));
    rig.ui(UiIntent::Scanner(ScanEvent::Trouble(
        crate::transfer::scan::Trouble::Lost,
        "take picture: No such device".to_owned(),
    )));
    rig.ui(UiIntent::Scanner(ScanEvent::Closed(Closed::Escape)));
    rig.ui(UiIntent::Scanner(ScanEvent::Available(false)));
    rig.ui(UiIntent::Scanner(ScanEvent::Available(false)));
    assert!(rig.view().notices.toasts.is_empty(), "the sheet said it");
    let notes = notes(&incoming);
    let expect = [
        "scanner opened",
        "scanner camera: USB Webcam, pictures of 1280x720",
        "scanner camera failed: the camera was lost while scanning (take picture: No such device)",
        "scanner closed: Escape",
        "scanner not available: no camera found",
    ];
    assert_eq!(notes.len(), expect.len(), "{notes:#?}");
    for (note, want) in notes.iter().zip(expect) {
        assert!(note.ends_with(want), "{note} / {want}");
    }
}

// ------------------------------------------------------------------ what is sent

mod choice {
    use std::time::Duration;

    use fennecpace_core::units::Speed;
    use fennecpace_core::workout::model::{
        Block, Step, StepEnd, StepKind, Target, Workout, WorkoutId,
    };
    use fennecpace_core::workout::zones::{ZoneId, ZoneKey, ZoneRef, default_range};

    use super::{Rig, count, open_link, rig_with};
    use crate::model::transfer::{BUSY, NONE_CHOSEN};
    use crate::model::types::{Command, PaceAction, UiIntent, Units};
    use crate::model::view::{Page, TransferReceive, TransferSend};
    use crate::model::workout_share::{ALREADY, ShareIntent};
    use crate::transfer::collect::{Collector, Taken};
    use crate::transfer::link::Part;
    use crate::transfer::payload::{Unpacked, unpack};
    use crate::transfer::tests::sample_workouts;
    use crate::transfer::{encode, encode_workouts};

    fn timed(minutes: u64, centi_kmh: u16) -> Block {
        Block::Step(Step::new(
            StepKind::Work,
            StepEnd::Time(Duration::from_secs(minutes * 60)),
            Target::Speed(Speed::from_centi_kmh(centi_kmh)),
        ))
    }

    fn workout(id: u128, name: &str, blocks: Vec<Block>) -> Workout {
        Workout {
            id: WorkoutId::from_u128(id),
            name: name.to_owned(),
            blocks,
        }
    }

    /// The receiver's own workouts.
    fn mine() -> Vec<Workout> {
        vec![
            workout(0x100, "Hills", vec![timed(5, 900)]),
            workout(0x101, "Tempo", vec![timed(20, 1100)]),
        ]
    }

    /// What the one code on the send sheet holds, read as a receiver reads it.
    fn shown(rig: &Rig) -> Unpacked {
        let view = rig.view().transfer;
        assert_eq!(view.send, TransferSend::Codes);
        assert_eq!(view.send_pages, 1, "one code");
        let part = Part::parse(view.send_link.expose()).expect("a link");
        let Taken::Complete(bytes) = Collector::default().take(part) else {
            panic!("one code is the whole set");
        };
        unpack(&bytes).expect("readable")
    }

    fn names(unpacked: Unpacked) -> Vec<String> {
        let Unpacked::Workouts(file) = unpacked else {
            panic!("workouts alone");
        };
        file.workouts.into_iter().map(|w| w.name).collect()
    }

    /// Every code of workouts alone, opened as links on the receiver.
    fn receive(rig: &mut Rig, workouts: &[Workout]) {
        for link in encode_workouts(workouts).expect("fits").links {
            open_link(rig, link.expose());
        }
    }

    fn share(rig: &mut Rig, intent: ShareIntent) {
        rig.ui(UiIntent::WorkoutShare(intent));
    }

    fn stored(rig: &Rig) -> Vec<Workout> {
        let Some(Command::SaveWorkouts(stored)) = rig.commands.last().cloned() else {
            panic!("stored");
        };
        stored
    }

    #[test]
    fn without_workouts_everything_says_that_the_other_device_loses_its_own() {
        let mut rig = rig_with(Vec::new());
        rig.ui(UiIntent::SendToPhone);
        let text = rig.view().transfer.send_everything;
        assert!(
            text.contains("the other device's workouts are removed"),
            "{text}"
        );
        rig.ui(UiIntent::MakeCodes);
        let text = rig.view().transfer.send_contents;
        assert!(text.contains("and no workouts."), "{text}");
    }

    #[test]
    fn everything_makes_the_codes_it_made_before_the_choice() {
        let mut rig = rig_with(sample_workouts(80));
        rig.ui(UiIntent::SendToPhone);
        let view = rig.view().transfer;
        assert_eq!(view.send, TransferSend::Choose);
        assert!(view.send_can_make);
        assert_eq!(view.send_summary, "Makes 2 codes.");
        assert!(
            view.send_everything.contains("your 80 workouts")
                && view
                    .send_everything
                    .contains("they replace its settings and workouts"),
            "{}",
            view.send_everything
        );
        rig.ui(UiIntent::MakeCodes);
        let before = encode(&rig.app.settings, rig.app.catalogue.saved()).expect("fits");
        let view = rig.view().transfer;
        assert_eq!(view.send, TransferSend::Codes);
        assert_eq!(view.send_link, before.links[0]);
        assert_eq!(view.send_pages, 2);
    }

    #[test]
    fn the_library_opens_the_sheet_on_workouts_only_and_one_ticked_workout_goes_alone() {
        let mut rig = rig_with(sample_workouts(3));
        rig.ui(UiIntent::SendWorkouts);
        let view = rig.view().transfer;
        assert!(view.send_workouts_only);
        assert_eq!(view.send_names, ["Intervals 1", "Hills 2", "Tempo 3"]);
        rig.ui(UiIntent::SendPickAll(false));
        rig.ui(UiIntent::SendPick(1, true));
        let view = rig.view().transfer;
        assert_eq!(view.send_picked, [false, true, false]);
        assert_eq!(view.send_summary, "1 of 3 chosen: 1 code.");
        assert!(view.send_can_make && !view.send_summary_warning);
        rig.ui(UiIntent::MakeCodes);
        assert_eq!(
            rig.view().transfer.send_contents,
            "1 workout, without settings. The other device adds them to its own; nothing \
             else changes there."
        );
        assert_eq!(names(shown(&rig)), ["Hills 2"]);
    }

    #[test]
    fn all_ticked_send_every_workout_in_the_librarys_order() {
        let mut rig = rig_with(sample_workouts(3));
        rig.ui(UiIntent::SendToPhone);
        rig.ui(UiIntent::SendWhat(true));
        rig.ui(UiIntent::SendPickAll(false));
        rig.ui(UiIntent::SendPick(2, true));
        rig.ui(UiIntent::SendPickAll(true));
        assert_eq!(rig.view().transfer.send_picked, [true, true, true]);
        assert_eq!(rig.view().transfer.send_summary, "3 of 3 chosen: 1 code.");
        rig.ui(UiIntent::MakeCodes);
        assert_eq!(names(shown(&rig)), ["Intervals 1", "Hills 2", "Tempo 3"]);
    }

    #[test]
    fn with_no_workout_chosen_nothing_is_sent() {
        let mut rig = rig_with(sample_workouts(3));
        rig.ui(UiIntent::SendWorkouts);
        rig.ui(UiIntent::SendPick(0, false));
        assert!(rig.view().transfer.send_can_make, "two left");
        rig.ui(UiIntent::SendPickAll(false));
        let view = rig.view().transfer;
        assert_eq!(view.send_picked, [false, false, false]);
        assert!(!view.send_can_make);
        assert!(view.send_summary_warning);
        assert_eq!(view.send_summary, NONE_CHOSEN);
        rig.ui(UiIntent::MakeCodes);
        let view = rig.view().transfer;
        assert_eq!(view.send, TransferSend::Choose, "no codes");
        assert!(view.send_link.is_empty());
    }

    #[test]
    fn a_selection_too_large_for_the_codes_cannot_be_sent_and_a_smaller_one_can() {
        let mut rig = rig_with(sample_workouts(1500));
        rig.ui(UiIntent::SendWorkouts);
        let view = rig.view().transfer;
        assert!(!view.send_can_make);
        assert!(view.send_summary_warning);
        assert!(
            view.send_summary
                .starts_with("1500 of 1500 chosen. The chosen workouts need ")
                && view.send_summary.contains("codes; at most 8 are shown"),
            "{}",
            view.send_summary
        );
        rig.ui(UiIntent::MakeCodes);
        assert_eq!(rig.view().transfer.send, TransferSend::Choose);
        rig.ui(UiIntent::SendPickAll(false));
        rig.ui(UiIntent::SendPick(0, true));
        assert!(rig.view().transfer.send_can_make);
        rig.ui(UiIntent::MakeCodes);
        assert_eq!(names(shown(&rig)), ["Intervals 1"]);
    }

    #[test]
    fn workouts_alone_are_added_and_settings_and_workouts_stay() {
        let mut rig = rig_with(mine());
        rig.app.settings.units = Units::Imperial;
        let before = rig.app.settings.clone();
        receive(
            &mut rig,
            &[
                workout(7, "Ladder", vec![timed(10, 1000)]),
                workout(8, "Easy", vec![timed(30, 800)]),
            ],
        );
        let view = rig.view();
        assert_eq!(view.transfer.receive, TransferReceive::Closed);
        assert_eq!(view.nav.page, Page::Workouts);
        assert!(!view.data.confirm_open, "not the import of everything");
        assert!(view.share.review_open);
        assert!(
            view.share
                .review_text
                .starts_with("From the codes you scanned.")
        );
        assert!(
            view.share
                .review_text
                .contains("Adds 2 workouts to your list; nothing else changes"),
            "{}",
            view.share.review_text
        );
        assert_eq!(view.share.confirm_text, "Import 2 workouts");
        assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
        share(&mut rig, ShareIntent::Confirm);
        let stored = stored(&rig);
        assert_eq!(
            stored[..2],
            mine()[..],
            "the workouts there stay as they were"
        );
        let added: Vec<_> = stored[2..].iter().map(|w| w.name.as_str()).collect();
        assert_eq!(added, ["Ladder", "Easy"]);
        assert_eq!(rig.app.settings, before, "the settings stay");
        assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
    }

    #[test]
    fn a_workout_already_there_is_offered_unticked_and_ids_are_never_matched() {
        let mut rig = rig_with(mine());
        receive(
            &mut rig,
            &[
                // The same name and steps as one there: already there.
                workout(0x555, "Hills", vec![timed(5, 900)]),
                // A name there with other steps: a free name is proposed.
                workout(0x556, "Tempo", vec![timed(25, 1150)]),
                // The id of one there, another workout: a new one, with a new id.
                workout(0x100, "Sprints", vec![timed(2, 1600)]),
            ],
        );
        let view = rig.view().share;
        let rows: Vec<_> = view
            .rows
            .iter()
            .map(|r| (r.name.as_str(), r.ticked))
            .collect();
        assert_eq!(
            rows,
            [("Hills #2", false), ("Tempo #2", true), ("Sprints", true)]
        );
        assert!(view.rows[0].note.contains(ALREADY), "{}", view.rows[0].note);
        share(&mut rig, ShareIntent::Confirm);
        let stored = stored(&rig);
        assert_eq!(stored[..2], mine()[..]);
        assert_eq!(stored.len(), 4);
        assert_eq!(stored[3].name, "Sprints");
        assert_ne!(stored[3].id, WorkoutId::from_u128(0x100));
    }

    #[test]
    fn a_built_in_zone_stays_a_zone_and_a_senders_own_becomes_its_speed() {
        let zone = |zone: ZoneRef, centi_kmh: u16| {
            Block::Step(Step::new(
                StepKind::Work,
                StepEnd::Time(Duration::from_secs(300)),
                Target::Zone {
                    zone,
                    speed: Speed::from_centi_kmh(centi_kmh),
                },
            ))
        };
        let tempo = ZoneRef::Builtin(ZoneKey::Tempo);
        let foreign = ZoneRef::Custom(ZoneId::from_u128(1));
        let mut rig = rig_with(Vec::new());
        // The receiver has an own zone too, under the id the sender's has: never matched.
        rig.ui(UiIntent::PaceZone(PaceAction::Add, 0, 0, String::new()));
        receive(
            &mut rig,
            &[
                workout(1, "Tempo day", vec![zone(tempo, 1500)]),
                workout(2, "Sender's own", vec![zone(foreign, 1137)]),
            ],
        );
        share(&mut rig, ShareIntent::Confirm);
        let stored = stored(&rig);
        let mine = default_range(ZoneKey::Tempo).mid_speed();
        assert_eq!(stored[0].blocks, vec![zone(tempo, mine.centi_kmh())]);
        assert_eq!(stored[1].blocks, vec![timed(5, 1140)]);
    }

    #[test]
    fn workouts_alone_while_a_workout_export_is_open_are_refused() {
        let mut rig = rig_with(mine());
        share(&mut rig, ShareIntent::StartSelecting);
        receive(&mut rig, &[workout(7, "Ladder", vec![timed(10, 1000)])]);
        let view = rig.view();
        assert_eq!(view.transfer.receive, TransferReceive::Failed);
        assert_eq!(view.transfer.receive_message, BUSY);
        assert!(!view.share.review_open);
        assert!(!view.data.busy, "\"Your data\" is free again");
    }
}
