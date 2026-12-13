//! Phone transfer: the states of the send sheet and of the receive sheet, the feature flag at
//! their entry points, and the rule that a link alone changes nothing and is refused while a
//! run or a check is open or a treadmill is connected.

use fennecpace_core::workout::model::{Workout, WorkoutId};
use fennecpace_sim::SimConfig;

use super::{Rig, agreed, running_free, secs};
use crate::backup::Imported;
use crate::model::App;
use crate::model::data::{Preview, REFUSED};
use crate::model::settings::Settings;
use crate::model::transfer::{
    BUSY, NO_SEND_IN_A_RUN, NOT_IN_A_CHECK, NOT_IN_A_RUN, Offered, SWITCHED_OFF,
};
use crate::model::types::{Command, Input, UiIntent};
use crate::model::view::{Page, TransferReceive, TransferSend};
use crate::transfer::link::{Link, LinkText};
use crate::transfer::send::{Ended, Progress};

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
const FLAGS: &str = "phone-transfer,simulated-treadmill";

fn link_text() -> String {
    format!("fennecpace://receive?v=1&a=192.168.1.20:47231&k={KEY}")
}

fn open_link(rig: &mut Rig, text: &str) {
    rig.ui(UiIntent::OpenLink(LinkText::new(text)));
}

/// The feature on; `send`: a desktop.
fn rig(send: bool) -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(agreed(Settings::default()), Some(FLAGS)).with_phone_send(send);
    rig
}

/// The feature off, on a desktop.
fn rig_off() -> Rig {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app =
        App::new(agreed(Settings::default()), Some("simulated-treadmill")).with_phone_send(true);
    rig
}

fn offered() -> Offered {
    Offered {
        link: LinkText::new(link_text()),
        address: "192.168.1.20".to_owned(),
    }
}

fn preview() -> Preview {
    Preview {
        file: "the data another device sent".to_owned(),
        workouts: 1,
        devices: 0,
        runs: 3,
    }
}

fn count(rig: &Rig, pick: fn(&Command) -> bool) -> usize {
    rig.commands.iter().filter(|c| pick(c)).count()
}

fn is_transfer(command: &Command) -> bool {
    matches!(
        command,
        Command::OfferTransfer { .. }
            | Command::EndOffer
            | Command::FetchTransfer(_)
            | Command::CancelFetch
            | Command::ApplyImport
    )
}

/// The one toast on screen: title and message.
fn toast(rig: &Rig) -> (String, String) {
    let toasts = rig.view().notices.toasts;
    assert_eq!(toasts.len(), 1, "{toasts:?}");
    (toasts[0].title.clone(), toasts[0].message.clone())
}

/// A rig whose send sheet shows the code.
fn waiting() -> Rig {
    let mut rig = rig(true);
    rig.ui(UiIntent::SendToPhone);
    rig.input(Input::TransferOffered(Ok(offered())));
    rig
}

/// A rig that asks whether to receive.
fn asking() -> Rig {
    let mut rig = rig(false);
    open_link(&mut rig, &link_text());
    assert_eq!(rig.view().transfer.receive, TransferReceive::Ask);
    rig
}

// ------------------------------------------------------------------ the flag

#[test]
fn with_the_flag_off_no_row_is_offered_and_nothing_can_be_started() {
    let mut rig = rig_off();
    let view = rig.view().transfer;
    assert!(!view.send_offered && !view.receive_offered);

    rig.ui(UiIntent::SendToPhone);
    rig.ui(UiIntent::ReceiveData);

    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Closed);
    assert_eq!(view.receive, TransferReceive::Closed);
    assert_eq!(count(&rig, is_transfer), 0);
}

#[test]
fn with_the_flag_off_a_link_gets_one_line_and_no_sheet() {
    let mut rig = rig_off();

    open_link(&mut rig, &link_text());

    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    assert_eq!(
        toast(&rig),
        ("Data not received".to_owned(), SWITCHED_OFF.to_owned())
    );
    assert_eq!(count(&rig, is_transfer), 0);
}

#[test]
fn with_the_flag_on_the_desktop_offers_both_rows_and_the_phone_one() {
    let view = rig(true).view().transfer;
    assert!(view.send_offered && view.receive_offered);
    let view = rig(false).view().transfer;
    assert!(!view.send_offered && view.receive_offered);
}

// ------------------------------------------------------------------ sending

#[test]
fn send_asks_for_an_offer_of_what_the_export_writes() {
    let mut rig = rig(true);
    rig.ui(UiIntent::SetOption(
        crate::model::SettingKey::GentleStop,
        false,
    ));

    rig.ui(UiIntent::SendToPhone);

    assert_eq!(rig.view().transfer.send, TransferSend::Preparing);
    let offers: Vec<_> = rig
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::OfferTransfer { settings, .. } => Some(settings),
            _ => None,
        })
        .collect();
    let [settings] = offers.as_slice() else {
        panic!("one offer: {:?}", rig.commands);
    };
    assert!(!settings.gentle_stop, "the settings in force");
}

#[test]
fn the_send_sheet_follows_the_offer_to_done() {
    let mut rig = rig(true);
    rig.ui(UiIntent::SendToPhone);
    rig.input(Input::TransferOffered(Ok(offered())));

    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Waiting);
    assert_eq!(view.send_link.expose(), link_text());
    assert_eq!(view.send_address, "192.168.1.20");

    rig.input(Input::TransferProgress(Progress::Sending));
    assert_eq!(rig.view().transfer.send, TransferSend::Sending);
    // A broken try: the code is good for another.
    rig.input(Input::TransferProgress(Progress::Waiting));
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Waiting);
    assert_eq!(view.send_link.expose(), link_text());

    rig.input(Input::TransferProgress(Progress::Sending));
    rig.input(Input::TransferProgress(Progress::Done));
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Done);
    assert!(view.send_link.is_empty(), "the spent code is gone");

    rig.ui(UiIntent::CloseSend);
    assert_eq!(rig.view().transfer.send, TransferSend::Closed);
    assert_eq!(count(&rig, |c| matches!(c, Command::EndOffer)), 1);
}

#[test]
fn an_offer_that_cannot_be_made_says_why() {
    let mut rig = rig(true);
    rig.ui(UiIntent::SendToPhone);

    rig.input(Input::TransferOffered(Err("No local network.".to_owned())));

    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Failed);
    assert_eq!(view.send_message, "No local network.");
    assert!(view.send_link.is_empty());
}

#[test]
fn an_offer_that_ends_without_a_transfer_says_why_and_shows_no_code() {
    for (ended, word) in [
        (Ended::TimedOut, "five minutes"),
        (Ended::TooManyAttempts, "failed attempts"),
        (Ended::Unconfirmed, "did not confirm"),
    ] {
        let mut rig = waiting();
        rig.input(Input::TransferProgress(Progress::Ended(ended)));
        let view = rig.view().transfer;
        assert_eq!(view.send, TransferSend::Failed, "{ended:?}");
        assert!(view.send_message.contains(word), "{}", view.send_message);
        assert!(view.send_link.is_empty(), "{ended:?}");
    }
}

#[test]
fn closing_the_send_sheet_ends_the_offer_in_every_state() {
    // While the driver still prepares: its late answer opens nothing.
    let mut rig = rig(true);
    rig.ui(UiIntent::SendToPhone);
    rig.ui(UiIntent::CloseSend);
    rig.input(Input::TransferOffered(Ok(offered())));
    assert_eq!(rig.view().transfer.send, TransferSend::Closed);
    assert_eq!(count(&rig, |c| matches!(c, Command::EndOffer)), 1);

    // While waiting: a late report of the ended offer opens nothing either.
    let mut rig = waiting();
    rig.ui(UiIntent::CloseSend);
    rig.input(Input::TransferProgress(Progress::Sending));
    assert_eq!(rig.view().transfer.send, TransferSend::Closed);
    assert_eq!(count(&rig, |c| matches!(c, Command::EndOffer)), 1);

    // Closed already: nothing to end.
    rig.ui(UiIntent::CloseSend);
    assert_eq!(count(&rig, |c| matches!(c, Command::EndOffer)), 1);
}

#[test]
fn the_phone_never_sends() {
    let mut rig = rig(false);
    rig.ui(UiIntent::SendToPhone);
    assert_eq!(rig.view().transfer.send, TransferSend::Closed);
    assert_eq!(count(&rig, is_transfer), 0);
}

#[test]
fn nothing_is_offered_during_a_run() {
    let mut rig = with_flag(running_free());
    let writes = rig.write_count();

    rig.ui(UiIntent::SendToPhone);

    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Failed);
    assert_eq!(view.send_message, NO_SEND_IN_A_RUN);
    assert_eq!(count(&rig, is_transfer), 0);
    assert_eq!(rig.write_count(), writes, "nothing sent to the belt");
}

/// Switches the feature on in a rig that is already somewhere (connected, in a run), as the
/// Experimental switch in Settings does.
fn with_flag(mut rig: Rig) -> Rig {
    rig.app = rig.app.with_phone_send(true);
    rig.ui(UiIntent::SetFeature("phone-transfer".to_owned(), true));
    assert!(rig.view().transfer.receive_offered);
    rig.commands.clear();
    rig
}

#[test]
fn a_second_send_while_the_sheet_is_open_does_nothing() {
    let mut rig = waiting();
    rig.ui(UiIntent::SendToPhone);
    assert_eq!(
        count(&rig, |c| matches!(c, Command::OfferTransfer { .. })),
        1
    );
    assert_eq!(rig.view().transfer.send, TransferSend::Waiting);
}

// ------------------------------------------------------------------ receiving

#[test]
fn a_link_does_nothing_while_the_safety_notice_is_up() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.app = App::new(Settings::default(), Some(FLAGS)).with_phone_send(true);
    assert!(rig.view().safety_notice.shown);
    open_link(&mut rig, &link_text());
    rig.ui(UiIntent::SendToPhone);
    rig.ui(UiIntent::ReceiveData);
    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Closed);
    assert_eq!(view.transfer.send, TransferSend::Closed);
    assert!(
        view.notices.toasts.is_empty(),
        "nothing is said over the notice"
    );
    assert!(rig.commands.is_empty(), "nothing is asked of the driver");
}

#[test]
fn a_link_alone_only_asks() {
    let mut rig = rig(false);
    let before = rig.view().settings;

    open_link(&mut rig, &link_text());

    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Ask);
    assert_eq!(view.transfer.receive_from, "192.168.1.20");
    assert_eq!(view.settings, before);
    assert!(!view.data.confirm_open && !view.data.busy);
    assert!(rig.commands.is_empty(), "{:?}", rig.commands);
}

#[test]
fn saying_no_to_the_question_connects_nowhere() {
    let mut rig = asking();
    rig.ui(UiIntent::CloseReceive);
    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    assert!(rig.commands.is_empty(), "{:?}", rig.commands);
}

#[test]
fn agreeing_fetches_and_the_ordinary_import_confirmation_follows() {
    let mut rig = asking();
    rig.import_applied = Some(Imported {
        settings: Settings {
            cap_speed: 900,
            ..Settings::default()
        },
        workouts: vec![Workout {
            id: WorkoutId::from_u128(0x500),
            name: "Hills".to_owned(),
            blocks: Vec::new(),
        }],
        devices: Vec::new(),
        runs_in_file: 3,
        runs_added: 3,
        runs_failed: 0,
    });

    rig.ui(UiIntent::AcceptTransfer);

    let expected = Link::parse(&link_text()).expect("a link");
    assert_eq!(rig.commands, [Command::FetchTransfer(expected)]);
    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Fetching);
    assert_eq!(view.transfer.receive_from, "192.168.1.20");
    assert!(view.data.busy, "no second import beside it");

    // The driver fetched and checked the file: the import's own question, on Settings.
    rig.input(Input::TransferFetched(Ok(preview())));
    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Closed);
    assert!(view.data.confirm_open);
    assert_eq!(view.data.confirm_counts, "1 workout, 0 devices, 3 runs");
    assert_eq!(view.data.confirm_file, "the data another device sent");
    assert_eq!(view.nav.page, Page::Settings);
    assert_ne!(view.settings.cap_speed, 900, "nothing imported yet");
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);

    // Only this tap imports.
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 1);
    let view = rig.view();
    assert_eq!(view.settings.cap_speed, 900);
    assert!(view.data.ok, "{}", view.data.message);
    assert_eq!(count(&rig, |c| matches!(c, Command::Connect(_))), 0);
}

#[test]
fn saying_no_to_the_import_confirmation_imports_nothing() {
    let mut rig = asking();
    rig.ui(UiIntent::AcceptTransfer);
    rig.input(Input::TransferFetched(Ok(preview())));

    rig.ui(UiIntent::CancelImport);

    assert!(!rig.view().data.confirm_open);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
    assert_eq!(count(&rig, |c| matches!(c, Command::ForgetImport)), 1);
}

#[test]
fn a_failed_fetch_says_why_and_leaves_the_import_free() {
    let mut rig = asking();
    rig.import_ready = Ok(preview());
    rig.ui(UiIntent::AcceptTransfer);

    rig.input(Input::TransferFetched(Err("No answer.".to_owned())));

    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Failed);
    assert_eq!(view.transfer.receive_message, "No answer.");
    assert!(!view.data.busy && !view.data.confirm_open);
    rig.ui(UiIntent::CloseReceive);
    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    // "Import data" works as before.
    rig.ui(UiIntent::ImportData);
    assert!(rig.view().data.confirm_open);
}

#[test]
fn cancelling_a_fetch_drops_its_answer() {
    let mut rig = asking();
    rig.ui(UiIntent::AcceptTransfer);

    rig.ui(UiIntent::CloseReceive);

    assert_eq!(count(&rig, |c| matches!(c, Command::CancelFetch)), 1);
    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Closed);
    assert!(!view.data.busy);
    // The fetch was done already: what it brought is let go, nothing opens.
    rig.input(Input::TransferFetched(Ok(preview())));
    let view = rig.view();
    assert!(!view.data.confirm_open);
    assert_eq!(view.transfer.receive, TransferReceive::Closed);
    assert_eq!(count(&rig, |c| matches!(c, Command::ForgetImport)), 1);
}

#[test]
fn an_answer_nobody_asked_for_opens_nothing() {
    let mut rig = rig(false);
    rig.input(Input::TransferFetched(Ok(preview())));
    rig.input(Input::TransferOffered(Ok(offered())));
    rig.input(Input::TransferProgress(Progress::Done));
    let view = rig.view();
    assert!(!view.data.confirm_open);
    assert_eq!(view.transfer.receive, TransferReceive::Closed);
    assert_eq!(view.transfer.send, TransferSend::Closed);
}

#[test]
fn accepting_without_a_question_does_nothing() {
    let mut rig = rig(false);
    rig.ui(UiIntent::AcceptTransfer);
    assert!(rig.commands.is_empty());
    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
}

// ------------------------------------------------------------------ refusals

#[test]
fn a_link_during_a_run_is_refused_and_covers_nothing() {
    let mut rig = with_flag(running_free());
    let writes = rig.write_count();

    open_link(&mut rig, &link_text());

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
    assert_eq!(count(&rig, is_transfer), 0);
    assert_eq!(rig.write_count(), writes, "nothing sent to the belt");
}

#[test]
fn a_link_during_a_treadmill_check_is_refused() {
    let mut rig = with_flag(Rig::new(SimConfig::full_control()));
    rig.ui(UiIntent::CheckDevice("simulator".to_owned()));
    assert!(rig.view().check.open);
    rig.commands.clear();

    open_link(&mut rig, &link_text());

    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    assert_eq!(toast(&rig).1, NOT_IN_A_CHECK);
    assert_eq!(count(&rig, is_transfer), 0);
}

#[test]
fn a_link_with_a_treadmill_connected_is_refused() {
    let mut rig = with_flag(Rig::connected());

    open_link(&mut rig, &link_text());

    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    assert_eq!(toast(&rig).1, REFUSED);
    assert_eq!(count(&rig, is_transfer), 0);
}

#[test]
fn a_treadmill_connected_while_the_question_is_open_refuses_the_fetch() {
    let mut rig = with_flag(Rig::new(SimConfig::full_control()));
    open_link(&mut rig, &link_text());
    rig.connect();
    rig.commands.clear();

    rig.ui(UiIntent::AcceptTransfer);

    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Failed);
    assert_eq!(view.receive_message, REFUSED);
    assert_eq!(count(&rig, is_transfer), 0);
}

#[test]
fn a_treadmill_connected_while_fetching_refuses_what_arrives() {
    let mut rig = with_flag(Rig::new(SimConfig::full_control()));
    open_link(&mut rig, &link_text());
    rig.ui(UiIntent::AcceptTransfer);
    rig.connect();

    rig.input(Input::TransferFetched(Ok(preview())));

    let view = rig.view();
    assert!(!view.data.confirm_open);
    assert_eq!(view.data.message, REFUSED);
    assert_eq!(count(&rig, |c| matches!(c, Command::ForgetImport)), 1);
    rig.ui(UiIntent::ConfirmImport);
    assert_eq!(count(&rig, |c| matches!(c, Command::ApplyImport)), 0);
}

#[test]
fn a_link_while_an_import_waits_for_its_answer_is_refused() {
    let mut rig = rig(false);
    rig.import_ready = Ok(preview());
    rig.ui(UiIntent::ImportData);
    assert!(rig.view().data.confirm_open);

    open_link(&mut rig, &link_text());

    assert_eq!(rig.view().transfer.receive, TransferReceive::Closed);
    assert_eq!(toast(&rig).1, BUSY);
    assert!(rig.view().data.confirm_open, "the open question stays");
}

#[test]
fn a_link_from_outside_does_not_replace_an_open_sheet() {
    // The send sheet with its code.
    let mut rig = waiting();
    open_link(&mut rig, &link_text());
    let view = rig.view().transfer;
    assert_eq!(view.send, TransferSend::Waiting);
    assert_eq!(view.receive, TransferReceive::Closed);
    assert_eq!(toast(&rig).1, BUSY);

    // A question that is open: a second link does not swap the address under the button.
    let mut rig = asking();
    open_link(
        &mut rig,
        &format!("fennecpace://receive?v=1&a=10.9.9.9:5000&k={KEY}"),
    );
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Ask);
    assert_eq!(view.receive_from, "192.168.1.20");
}

#[test]
fn what_is_no_link_from_outside_is_a_notice_and_no_sheet() {
    for (text, word) in [
        ("", "no link"),
        ("https://example.com/", "not a FennecPace transfer link"),
        (
            "fennecpace://receive?v=1&a=example.com:47231&k=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            "not a FennecPace transfer link",
        ),
        (
            "fennecpace://receive?v=1&a=8.8.8.8:47231&k=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            "local network",
        ),
        (
            "fennecpace://receive?v=2&a=192.168.1.20:47231&k=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
            "newer FennecPace",
        ),
    ] {
        let mut rig = rig(false);
        open_link(&mut rig, text);
        assert_eq!(
            rig.view().transfer.receive,
            TransferReceive::Closed,
            "{text}"
        );
        let (_, message) = toast(&rig);
        assert!(message.contains(word), "{text}: {message}");
        assert!(rig.commands.is_empty(), "{text}");
    }
}

// ------------------------------------------------------------------ the pasted link

#[test]
fn a_pasted_link_goes_the_same_way_as_a_scanned_one() {
    let mut rig = rig(true);
    rig.ui(UiIntent::ReceiveData);
    assert_eq!(rig.view().transfer.receive, TransferReceive::Paste);

    open_link(&mut rig, &link_text());

    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Ask);
    assert_eq!(view.receive_from, "192.168.1.20");
    assert!(rig.commands.is_empty(), "asked first: {:?}", rig.commands);
}

#[test]
fn a_pasted_text_that_is_no_link_is_answered_in_the_sheet() {
    let mut rig = rig(true);
    rig.ui(UiIntent::ReceiveData);

    open_link(&mut rig, "hello");

    let view = rig.view();
    assert_eq!(view.transfer.receive, TransferReceive::Failed);
    assert_eq!(
        view.transfer.receive_message,
        "This is not a FennecPace transfer link."
    );
    assert!(view.notices.toasts.is_empty());
    assert!(rig.commands.is_empty());
}

#[test]
fn the_receive_sheet_says_why_it_cannot_open_now() {
    let mut rig = with_flag(Rig::connected());
    rig.ui(UiIntent::ReceiveData);
    let view = rig.view().transfer;
    assert_eq!(view.receive, TransferReceive::Failed);
    assert_eq!(view.receive_message, REFUSED);
}

// ------------------------------------------------------------------ the secret

#[test]
fn the_secret_is_in_no_printed_view_intent_or_command() {
    let mut rig = waiting();
    let view = format!("{:?}", rig.view());
    assert!(!view.contains(KEY), "the view prints the secret");

    let intent = format!("{:?}", UiIntent::OpenLink(LinkText::new(link_text())));
    assert!(!intent.contains(KEY), "{intent}");

    rig.ui(UiIntent::CloseSend);
    open_link(&mut rig, &link_text());
    rig.ui(UiIntent::AcceptTransfer);
    let commands = format!("{:?}", rig.commands);
    assert!(!commands.contains(KEY), "{commands}");
    assert!(commands.contains("192.168.1.20:47231"), "{commands}");
    let _ = secs(0);
}
