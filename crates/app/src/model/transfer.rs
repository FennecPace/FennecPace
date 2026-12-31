//! Device transfer (feature `phone-transfer`, stable: always on): where the two sheets stand.
//! The QR codes hold the data itself; the format, its limits and the threat model are in
//! [`crate::transfer`]. This module decides what the user sees and what is asked of the
//! driver.
//!
//! # Sending
//!
//! [`UiIntent::SendToPhone`] opens the sheet on the choice of what to send: "Everything"
//! (chosen at first: the settings with the zones and all saved workouts, which replace the
//! other device's) or "Workouts only" (the saved workouts ticked in a list, all at first,
//! with "All" and "None"; the other device adds them and changes nothing else). The workout
//! library opens the same sheet with "Workouts only" chosen ([`UiIntent::SendWorkouts`]). A
//! line says how many workouts are chosen and how many codes that makes; with none chosen,
//! or more than [`MAX_CODES`] codes' worth, "Show codes" is off and the line says why.
//! [`UiIntent::MakeCodes`] packs what is chosen ([`crate::transfer::encode`],
//! [`crate::transfer::encode_workouts`]); the sheet shows one code at a time,
//! "Code 1 of 3", with Back and Next. With more than one code the pages turn by themselves,
//! every [`TURN_EVERY`], after the last comes the first, so a scanner held at the screen
//! reads the whole set without a tap. The time comes from the model's tick
//! ([`App::transfer_tick`]); nothing turns while the sheet is closed. The switch "Turn pages
//! by itself" ([`UiIntent::TurnCodes`]) is on each time the sheet opens; Back or Next by hand
//! switches it off. More than [`MAX_CODES`] codes are not shown: the sheet
//! says it is too much for codes, points to "Export my data", and offers the codes of the
//! settings alone ([`UiIntent::SendWithoutWorkouts`]). Not offered during a run. Nothing is
//! sent anywhere: the codes are only drawn.
//!
//! # Receiving
//!
//! A link ([`UiIntent::OpenLink`]) is input from anywhere, so it adds one part to the codes
//! collected, at most:
//!
//! 1. During a run or a treadmill check, with a treadmill connected, or with another export
//!    or import under way, it is refused with a notice that says why, and no sheet opens over
//!    what the user is doing. A link of FennecPace 0.2.0 says that it comes from an older
//!    version.
//! 2. It is read by [`Part::parse`] and goes to the [`Collector`]: the receive sheet opens and
//!    shows which codes of the set are there ("2 of 3 codes scanned").
//! 3. Once the set is complete and its checksum holds, the driver unpacks and checks it
//!    ([`Command::ReadCodes`]). Everything becomes the ordinary import's confirmation
//!    ([`super::data`]), which says that the settings and workouts are replaced and runs and
//!    saved devices stay; the same "Import" tap, the same refusals. Workouts alone open the
//!    import sheet of workout files ([`super::workout_share`]) on the workout library: the
//!    same checks, names, duplicates and pace zones as a file's, and it says that only
//!    workouts are added and nothing else changes. Nothing is written before that tap.
//!
//! # Scanning in the app
//!
//! Where the platform has a camera scanner of the app's own ([`App::with_code_scanner`]:
//! Android with a camera, Linux or Windows with a camera of the computer), the receive row and the receive sheet offer "Scan codes"
//! ([`UiIntent::ScanCodes`]). The refusals of receiving are checked before the camera opens,
//! with the same texts; only then is the scanner asked to open ([`Command::OpenScanner`]).
//! Each code it decodes ([`UiIntent::ScannedLink`]) takes the way of a link above, into the
//! same collection (a set may be scanned partly each way), and the scanner is told what came
//! of it ([`Command::ScanAnswer`]): "2 of 3 scanned" (also for a code scanned before: the
//! send sheet's pages come round again, so that is no mistake), why it was not taken, or to close because the set is complete or nothing can be received now. What the
//! platform reports ([`UiIntent::Scanner`]: opened, the camera refused, closed and why) is
//! noted, and a refused camera says that the phone's camera app can scan the codes instead.
//! A computer's scanner (Linux, Windows) shows its camera's trouble in its own sheet and stays
//! open; the model notes it. Whether a computer has a camera is asked again each time the
//! receive sheet opens ([`Command::RecheckScanner`], answered by [`ScanEvent::Available`]).
//!
//! Every step leaves a note in the session log, never the data. Nothing here connects to
//! anything, and an import never does.

use std::time::Duration;

use fennecpace_core::features::Feature;
use fennecpace_core::workout::model::{Workout, WorkoutId};

use super::data::Preview;
use super::text::counted;
use super::toasts::ToastKey;
use super::types::{Command, UiIntent};
use super::view::{Page, ToastTone, TransferReceive, TransferSend, TransferView, int};
use super::{App, data};
use crate::ext::StrExt as _;
use crate::transfer::collect::{Collector, Taken};
use crate::transfer::link::{LinkError, LinkText, Part};
use crate::transfer::scan::{Closed, ScanAnswer, ScanEvent};
use crate::transfer::{CodeSet, MAX_CODES, Packed, TooMuch};
use crate::workout_file::WorkoutFile;

/// How long each code stays on screen while the pages turn by themselves. Chosen, not
/// measured: long enough for a phone's scanner to focus and read a dense code, short enough
/// that a set of [`MAX_CODES`] goes round in well under a minute.
pub const TURN_EVERY: Duration = Duration::from_millis(1500);

/// What a complete set held, as the driver read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    /// Everything: the ordinary import's confirmation follows (the driver keeps the data).
    Everything(Preview),
    /// Workouts alone, checked as a workout file's: the import sheet of workout files
    /// follows.
    Workouts(WorkoutFile),
}

/// The choice on the send sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    /// "Workouts only" (else "Everything").
    workouts_only: bool,
    /// The saved workouts ticked for "Workouts only", by id.
    chosen: Vec<WorkoutId>,
    /// The codes the choice makes, or why none.
    codes: Result<usize, TooMuch>,
}

/// What a set of codes on screen holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Contents {
    /// The settings and this many workouts, `None`: the workouts left out.
    Everything(Option<usize>),
    /// This many workouts alone.
    Workouts(usize),
}

/// Where "Send to another device" stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Sending {
    /// The sheet is closed.
    #[default]
    Closed,
    /// What to send is chosen.
    Choose(Choice),
    /// The codes are on screen; `page` from 0. `contents`: what they hold. `turning`: the
    /// pages turn by themselves; `shown`: how long the page has been on screen since it came
    /// or the turning was switched on.
    Codes {
        set: CodeSet,
        page: usize,
        contents: Contents,
        turning: bool,
        shown: Duration,
    },
    /// More than [`MAX_CODES`] codes would be needed for everything: how many, and the saved
    /// workouts.
    TooMuch { codes: usize, workouts: usize },
    /// No codes: why.
    Failed(String),
}

/// Where "Receive from another device" stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Receiving {
    /// The sheet is closed; nothing is collected.
    #[default]
    Closed,
    /// The sheet is open: the codes of the set so far, the field for a pasted link, and a
    /// line about the last link (empty, or why it was not taken).
    Open(String),
    /// The set is complete; the driver unpacks and checks it.
    Reading,
    /// Nothing usable was received: why. The codes collected are gone.
    Failed(String),
}

/// The two sheets of the device transfer and the codes collected.
#[derive(Debug, Clone, Default)]
pub struct PhoneTransfer {
    sending: Sending,
    receiving: Receiving,
    collector: Collector,
    /// The import confirmation on screen came from codes: its answer is logged.
    import_offered: bool,
    /// The platform has a camera scanner of the app's own ("Scan codes").
    scanner: bool,
}

/// Why nothing is received during a run.
pub const NOT_IN_A_RUN: &str = "Data cannot be received during a run. Finish the run, then \
                                scan the codes again.";

/// Why nothing is received while a check is open.
pub const NOT_IN_A_CHECK: &str = "Data cannot be received during a treadmill check. Close the \
                                  check, then scan the codes again.";

/// Why nothing is received while "Your data" or the other sheet is busy.
pub const BUSY: &str = "Another export or import is under way. Finish it first.";

/// Why nothing is sent during a run.
pub const NO_SEND_IN_A_RUN: &str = "Not during a run. Finish the run first.";

/// Why a set was dropped for its time-out.
pub const TIMED_OUT: &str = "No further code was scanned for five minutes, so the codes \
                             scanned so far were let go. Scan all codes of the set again.";

/// Why a set was dropped for a part that came twice with other content.
pub const CONFLICT: &str = "A code was read twice with different content. The codes scanned \
                            so far were let go. Scan all codes of the set again.";

/// Why a complete set was dropped: its checksum failed.
pub const DAMAGED: &str = "The codes do not fit together: one was not read correctly or \
                           comes from another set. Scan all codes of the set again.";

/// What the sheet says when a code of another set dropped the one under way.
pub const NEW_SET: &str = "This code belongs to another set: the codes scanned before were \
                           let go.";

/// Why the scanner did not open: the camera was refused.
pub const CAMERA_DENIED: &str = "The phone's camera app can scan the codes instead: open it, \
                                 point it at each code and open its link in FennecPace.";

/// Why the scanner did not open: the camera was refused for good.
pub const CAMERA_DENIED_FOR_GOOD: &str = "The phone's camera app can scan the codes instead: \
                                          open it, point it at each code and open its link in \
                                          FennecPace. To scan in the app, allow the camera in \
                                          the phone's Settings, Apps, FennecPace, Permissions.";

/// Why the scanner closed or did not open: the camera could not be used.
pub const SCANNER_FAILED: &str = "The camera could not be used. The phone's camera app can \
                                  scan the codes instead.";

const TITLE_NOT_RECEIVED: &str = "Data not received";
const TITLE_DISCONNECT: &str = "Disconnect the treadmill first";
const TITLE_NO_CAMERA: &str = "Camera not allowed";
const TITLE_SCANNER_FAILED: &str = "Scanner not available";

/// The title over `why` nothing was received: what to do, where one thing is in the way.
fn not_received_title(why: &str) -> &'static str {
    if why == data::REFUSED {
        TITLE_DISCONNECT
    } else {
        TITLE_NOT_RECEIVED
    }
}

impl PhoneTransfer {
    /// Whether neither sheet is open.
    #[must_use]
    pub fn idle(&self) -> bool {
        self.sending == Sending::Closed && self.receiving == Receiving::Closed
    }

    /// The view of both sheets and of the two Settings rows; `enabled`: the feature is on;
    /// `saved`: the saved workouts, for the choice.
    #[must_use]
    pub fn view(&self, enabled: bool, saved: &[Workout]) -> TransferView {
        let mut view = TransferView {
            send_offered: enabled,
            receive_offered: enabled,
            scan_offered: enabled && self.scanner,
            ..TransferView::default()
        };
        match &self.sending {
            Sending::Closed => {}
            Sending::Choose(choice) => {
                view.send = TransferSend::Choose;
                view.send_workouts_only = choice.workouts_only;
                view.send_everything = everything_text(saved.len());
                view.send_names = saved.iter().map(|w| w.name.clone()).collect();
                view.send_picked = saved
                    .iter()
                    .map(|w| choice.chosen.contains(&w.id))
                    .collect();
                let (summary, warning) = summary(choice, saved.len());
                view.send_summary = summary;
                view.send_summary_warning = warning;
                view.send_can_make = can_make(choice);
            }
            Sending::Codes {
                set,
                page,
                contents: what,
                turning,
                ..
            } => {
                let turns = set.links.len() > 1;
                view.send = TransferSend::Codes;
                view.send_can_turn = turns;
                view.send_turning = turns && *turning;
                view.send_link = set.links.get(*page).cloned().unwrap_or_default();
                view.send_page = int(page + 1);
                view.send_pages = int(set.links.len());
                view.send_contents = contents(*what);
            }
            Sending::TooMuch { codes, workouts } => {
                view.send = TransferSend::TooMuch;
                view.send_message = too_much_text(*codes, false);
                view.send_can_leave_out = *workouts > 0;
            }
            Sending::Failed(why) => {
                view.send = TransferSend::Failed;
                view.send_message.clone_from(why);
            }
        }
        let slots = self.collector.slots();
        view.receive_count = int(slots.len());
        view.receive_have = int(slots.iter().filter(|s| **s).count());
        view.receive_slots = slots;
        match &self.receiving {
            Receiving::Closed => {}
            Receiving::Open(note) => {
                view.receive = TransferReceive::Open;
                view.receive_message.clone_from(note);
            }
            Receiving::Reading => view.receive = TransferReceive::Reading,
            Receiving::Failed(why) => {
                view.receive = TransferReceive::Failed;
                not_received_title(why).clone_into(&mut view.receive_title);
                view.receive_message.clone_from(why);
            }
        }
        view
    }
}

/// "1 workout", "3 workouts", "no workouts".
fn workouts_text(n: usize) -> String {
    if n == 0 {
        "no workouts".to_owned()
    } else {
        counted(n, "workout", "workouts")
    }
}

/// The sheet's line on what the codes hold.
fn contents(what: Contents) -> String {
    match what {
        Contents::Everything(workouts) => {
            let what = match workouts {
                None => "Settings with pace and heart-rate zones; workouts left out.".to_owned(),
                Some(n) => format!(
                    "Settings with pace and heart-rate zones, and {}.",
                    workouts_text(n)
                ),
            };
            format!("{what} Runs and saved devices are not included.")
        }
        Contents::Workouts(n) => format!(
            "{}, without settings. The other device adds them to its own; nothing else \
             changes there.",
            workouts_text(n).capitalized()
        ),
    }
}

/// The choice "Everything": what it carries and does on the other device.
fn everything_text(saved: usize) -> String {
    if saved == 0 {
        return "Your settings with the pace and heart-rate zones. You have no workouts, so the \
                other device's workouts are removed; its runs and saved devices stay as they are."
            .to_owned();
    }
    format!(
        "Your settings with the pace and heart-rate zones, and your {}. On the other device \
         they replace its settings and workouts; its runs and saved devices stay as they are.",
        workouts_text(saved)
    )
}

/// What the sheet says when the data needs more than [`MAX_CODES`] codes; `alone`: of
/// workouts chosen alone.
fn too_much_text(codes: usize, alone: bool) -> String {
    let codes = if codes > MAX_CODES {
        format!("{codes} codes")
    } else {
        "too many codes".to_owned()
    };
    if alone {
        format!(
            "The chosen workouts need {codes}; at most {MAX_CODES} are shown, because \
             scanning more is more work than copying a file. Choose fewer workouts, or export \
             them as a workout file (Workouts, Export workouts) and copy it to the other device."
        )
    } else {
        format!(
            "Your settings and workouts need {codes}; at most {MAX_CODES} are shown, because \
             scanning more is more work than copying a file. Use Export my data (Settings, \
             Data) and copy the file to the other device, or send the settings without the \
             workouts."
        )
    }
}

/// Why no workout is chosen.
pub const NONE_CHOSEN: &str = "No workout chosen: tick at least one to send.";

/// Why "Workouts only" has nothing to send.
pub const NO_WORKOUTS: &str = "You have no workouts of your own to send.";

/// The choice's line: what is chosen and the codes it makes, or why nothing can be sent
/// (`true`: a warning).
fn summary(choice: &Choice, saved: usize) -> (String, bool) {
    if !choice.workouts_only {
        return match choice.codes {
            Ok(codes) => (format!("Makes {}.", counted(codes, "code", "codes")), false),
            Err(TooMuch::Codes(codes)) => (too_much_text(codes, false), true),
            Err(TooMuch::Empty) => ("The codes could not be made.".to_owned(), true),
        };
    }
    if saved == 0 {
        return (NO_WORKOUTS.to_owned(), true);
    }
    let chosen = format!("{} of {saved} chosen", choice.chosen.len());
    match choice.codes {
        _ if choice.chosen.is_empty() => (NONE_CHOSEN.to_owned(), true),
        Ok(codes) => (
            format!("{chosen}: {}.", counted(codes, "code", "codes")),
            false,
        ),
        Err(TooMuch::Codes(codes)) => (format!("{chosen}. {}", too_much_text(codes, true)), true),
        Err(TooMuch::Empty) => (NONE_CHOSEN.to_owned(), true),
    }
}

/// Whether "Show codes" makes codes: everything always (too much for codes says so and
/// offers to leave the workouts out), workouts alone when they fit.
const fn can_make(choice: &Choice) -> bool {
    !choice.workouts_only || choice.codes.is_ok()
}

/// The log's word for a link that was not taken.
const fn refused_note(why: LinkError) -> &'static str {
    match why {
        LinkError::Empty => "no text",
        LinkError::TooLong => "too long",
        LinkError::NotALink => "not a link of the app",
        LinkError::Old => "a link of the network transfer of 0.2.0",
        LinkError::Malformed => "malformed",
        LinkError::Version => "a newer version",
    }
}

impl PhoneTransfer {
    /// Whether the platform has a camera scanner.
    pub(super) const fn has_scanner(&self) -> bool {
        self.scanner
    }
}

impl App {
    /// The same model on a platform that has (`true`) or has not (`false`) a camera scanner
    /// of the app's own: "Scan codes" is offered only where it has.
    #[must_use]
    pub const fn with_code_scanner(mut self, available: bool) -> Self {
        self.transfer.scanner = available;
        self
    }

    /// The view of the device transfer.
    pub(super) fn transfer_view(&self) -> TransferView {
        self.transfer
            .view(self.feature(Feature::PhoneTransfer), self.catalogue.saved())
    }

    /// Whether a run or the summary of one is on screen.
    pub(super) const fn run_on_screen(&self) -> bool {
        self.run.is_some() || self.finished.is_some()
    }

    /// Why nothing that was received may open now, if so: a check is open, or a run or its
    /// summary is on screen. The check comes first: its control test opens a run of its own.
    fn screen_taken(&self) -> Option<&'static str> {
        if self.check.is_open() {
            Some(NOT_IN_A_CHECK)
        } else if self.run_on_screen() {
            Some(NOT_IN_A_RUN)
        } else {
            None
        }
    }

    /// Why nothing may be received now, if so: a run or its summary on screen, a check open,
    /// a treadmill connected or connecting (the ordinary import's rule), or "Your data" busy.
    fn receive_refused(&self) -> Option<&'static str> {
        if let Some(why) = self.screen_taken() {
            Some(why)
        } else if self.import_refused() {
            Some(data::REFUSED)
        } else if !self.data.idle() {
            Some(BUSY)
        } else {
            None
        }
    }

    /// One of the transfer's intents.
    pub(super) fn transfer_intent(&mut self, intent: UiIntent) {
        match intent {
            UiIntent::SendToPhone | UiIntent::SendWorkouts => {
                if self.transfer.idle() {
                    self.open_send(matches!(intent, UiIntent::SendWorkouts));
                }
            }
            UiIntent::SendWhat(workouts_only) => {
                if let Sending::Choose(choice) = &mut self.transfer.sending {
                    choice.workouts_only = workouts_only;
                    self.count_codes();
                }
            }
            UiIntent::SendPick(index, on) => {
                let id = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.catalogue.saved().get(i))
                    .map(|w| w.id);
                if let (Sending::Choose(choice), Some(id)) = (&mut self.transfer.sending, id) {
                    choice.chosen.retain(|c| *c != id);
                    if on {
                        choice.chosen.push(id);
                    }
                    self.count_codes();
                }
            }
            UiIntent::SendPickAll(on) => {
                let all: Vec<WorkoutId> = self.catalogue.saved().iter().map(|w| w.id).collect();
                if let Sending::Choose(choice) = &mut self.transfer.sending {
                    choice.chosen = if on { all } else { Vec::new() };
                    self.count_codes();
                }
            }
            UiIntent::MakeCodes => {
                if let Sending::Choose(choice) = &self.transfer.sending {
                    if !choice.workouts_only {
                        self.send_to_phone(true);
                    } else if can_make(choice) {
                        self.send_workouts();
                    } else {
                        self.journal.transfer(&format!(
                            "no codes: {} of {} workouts chosen, {}",
                            choice.chosen.len(),
                            self.catalogue.saved().len(),
                            match choice.codes {
                                Err(TooMuch::Codes(n)) => format!("{n} codes needed"),
                                _ => "none".to_owned(),
                            }
                        ));
                    }
                }
            }
            UiIntent::SendWithoutWorkouts => {
                if matches!(self.transfer.sending, Sending::TooMuch { .. }) {
                    self.send_to_phone(false);
                }
            }
            UiIntent::NextCode | UiIntent::PreviousCode => {
                if let Sending::Codes {
                    set,
                    page,
                    turning,
                    shown,
                    ..
                } = &mut self.transfer.sending
                {
                    // The user took over: the pages no longer turn by themselves.
                    *turning = false;
                    *shown = Duration::ZERO;
                    *page = if matches!(intent, UiIntent::NextCode) {
                        (*page + 1).min(set.links.len().saturating_sub(1))
                    } else {
                        page.saturating_sub(1)
                    };
                }
            }
            UiIntent::TurnCodes(on) => {
                if let Sending::Codes { turning, shown, .. } = &mut self.transfer.sending {
                    // Switched on again: the page shown stays a full turn before the next.
                    *turning = on;
                    *shown = Duration::ZERO;
                }
            }
            UiIntent::CloseSend => self.transfer.sending = Sending::Closed,
            UiIntent::ReceiveData => {
                if self.feature(Feature::PhoneTransfer) && self.transfer.idle() {
                    self.transfer.receiving = match self.receive_refused() {
                        Some(why) => Receiving::Failed(why.to_owned()),
                        None => {
                            // A camera plugged in since the start is found here, so the
                            // sheet can offer "Scan codes" without a restart.
                            self.out.push(Command::RecheckScanner);
                            Receiving::Open(String::new())
                        }
                    };
                }
            }
            // The link of a sync server comes through the same doors.
            UiIntent::OpenLink(text) => {
                if self.sync_link(&text).is_none() {
                    self.open_link(&text, false);
                }
            }
            UiIntent::ScanCodes => self.scan_codes(),
            UiIntent::ScannedLink(text) => {
                let answer = match self.sync_link(&text) {
                    Some(answer) => {
                        self.transfer_let_go();
                        answer
                    }
                    None => self.open_link(&text, true),
                };
                self.out.push(Command::ScanAnswer(answer));
            }
            UiIntent::Scanner(event) => self.scanner_event(event),
            UiIntent::CloseReceive => {
                if self.transfer.receiving == Receiving::Reading {
                    // The driver's answer is let go when it comes; "Your data" is free again.
                    self.data.nothing_picked();
                }
                self.drop_set("the sheet was closed");
                self.transfer.receiving = Receiving::Closed;
            }
            _ => {}
        }
    }

    /// Closes the receive sheet: what was scanned from it was the code of a sync server.
    fn transfer_let_go(&mut self) {
        if matches!(self.transfer.receiving, Receiving::Open(_)) {
            self.drop_set("the code of a sync server was scanned");
            self.transfer.receiving = Receiving::Closed;
        }
    }

    /// Forgets the codes collected, with a note that says why, if there were any.
    fn drop_set(&mut self, why: &str) {
        let slots = self.transfer.collector.slots();
        let set = self.transfer.collector.set();
        if self.transfer.collector.clear()
            && let Some(set) = set
        {
            let have = slots.iter().filter(|s| **s).count();
            self.journal.transfer(&format!(
                "set {set:08x} dropped with {have} of {} codes: {why}",
                slots.len()
            ));
        }
    }

    /// Opens the send sheet on its choice: "Everything", or (`workouts_only`) "Workouts
    /// only"; every saved workout ticked.
    fn open_send(&mut self, workouts_only: bool) {
        if !self.feature(Feature::PhoneTransfer) {
            return;
        }
        if self.run.is_some() {
            self.transfer.sending = Sending::Failed(NO_SEND_IN_A_RUN.to_owned());
            return;
        }
        self.transfer.sending = Sending::Choose(Choice {
            workouts_only,
            chosen: self.catalogue.saved().iter().map(|w| w.id).collect(),
            codes: Err(TooMuch::Empty),
        });
        self.count_codes();
    }

    /// The chosen workouts, in the library's order.
    fn chosen_workouts(&self, chosen: &[WorkoutId]) -> Vec<Workout> {
        self.catalogue
            .saved()
            .iter()
            .filter(|w| chosen.contains(&w.id))
            .cloned()
            .collect()
    }

    /// Counts the codes the choice makes (packs it, as "Show codes" will).
    fn count_codes(&mut self) {
        let Sending::Choose(choice) = &self.transfer.sending else {
            return;
        };
        let set = if choice.workouts_only {
            crate::transfer::encode_workouts(&self.chosen_workouts(&choice.chosen))
        } else {
            crate::transfer::encode(&self.settings, self.catalogue.saved())
        };
        if let Sending::Choose(choice) = &mut self.transfer.sending {
            choice.codes = set.map(|set| set.links.len());
        }
    }

    /// Makes the codes of the chosen workouts alone.
    fn send_workouts(&mut self) {
        let Sending::Choose(choice) = &self.transfer.sending else {
            return;
        };
        let list = self.chosen_workouts(&choice.chosen);
        let of = self.catalogue.saved().len();
        self.transfer.sending = match crate::transfer::encode_workouts(&list) {
            Ok(set) => {
                self.journal.transfer(&format!(
                    "codes made: set {:08x}, {} codes, {} bytes, workouts only: {} of {of}",
                    set.set,
                    set.links.len(),
                    set.bytes,
                    list.len()
                ));
                Sending::Codes {
                    set,
                    page: 0,
                    contents: Contents::Workouts(list.len()),
                    turning: true,
                    shown: Duration::ZERO,
                }
            }
            // Not reached: "Show codes" is off for these.
            Err(_) => return,
        };
    }

    /// Makes the codes: of the settings and workouts, or (`workouts` false) of the settings
    /// alone.
    fn send_to_phone(&mut self, workouts: bool) {
        if !self.feature(Feature::PhoneTransfer) {
            return;
        }
        if self.run.is_some() {
            self.transfer.sending = Sending::Failed(NO_SEND_IN_A_RUN.to_owned());
            return;
        }
        let saved = if workouts {
            self.catalogue.saved()
        } else {
            &[]
        };
        let count = self.catalogue.saved().len();
        self.transfer.sending = match crate::transfer::encode(&self.settings, saved) {
            Ok(set) => {
                self.journal.transfer(&format!(
                    "codes made: set {:08x}, {} codes, {} bytes, {} workouts",
                    set.set,
                    set.links.len(),
                    set.bytes,
                    saved.len()
                ));
                Sending::Codes {
                    set,
                    page: 0,
                    contents: Contents::Everything(workouts.then_some(count)),
                    turning: true,
                    shown: Duration::ZERO,
                }
            }
            Err(TooMuch::Codes(codes)) => {
                self.journal.transfer(&format!(
                    "too much for codes: {codes} codes needed, at most {MAX_CODES}"
                ));
                Sending::TooMuch {
                    codes,
                    workouts: count,
                }
            }
            Err(TooMuch::Empty) => {
                self.journal
                    .transfer("no codes: the data could not be packed");
                Sending::Failed("The codes could not be made.".to_owned())
            }
        };
    }

    /// A link arrived: opened in the app by the system (the phone's camera app read it),
    /// pasted into the receive sheet, or (`scanned`) decoded by the app's own scanner. It only
    /// ever adds a part to the codes collected. The answer is what the scanner shows; only a
    /// scanned link's is used.
    fn open_link(&mut self, text: &LinkText, scanned: bool) -> ScanAnswer {
        // With the sheet open its line says why a link was not taken; from outside a notice
        // that covers nothing does, and a sheet opens only for a part that was taken. A
        // scanned code that was not taken is said in the scanner only, unless the scanner
        // closes for it (`end`): then the app says it too.
        let open = matches!(self.transfer.receiving, Receiving::Open(_));
        let refuse = |app: &mut Self, why: &str, end: bool| {
            if open {
                app.transfer.receiving = if end {
                    Receiving::Failed(why.to_owned())
                } else {
                    Receiving::Open(why.to_owned())
                };
            } else if !scanned || end {
                app.toasts.push(
                    ToastKey::Transfer,
                    not_received_title(why),
                    why,
                    ToastTone::Warning,
                );
            }
            ScanAnswer {
                line: why.to_owned(),
                finish: end,
            }
        };
        let what = if scanned { "scanned code" } else { "link" };
        if self.transfer.sending != Sending::Closed
            || matches!(self.transfer.receiving, Receiving::Reading)
        {
            self.journal.transfer(&format!("{what} refused: busy"));
            let mut answer = refuse(self, BUSY, false);
            answer.finish = scanned;
            return answer;
        }
        if let Some(why) = self.receive_refused() {
            self.journal.transfer(&format!("{what} refused: not now"));
            self.drop_set("receiving is not possible now");
            return refuse(self, why, true);
        }
        let part = match Part::parse(text.expose()) {
            Ok(part) => part,
            Err(why) => {
                self.journal.transfer(&format!(
                    "{what} refused ({} bytes): {}",
                    text.len(),
                    refused_note(why)
                ));
                return refuse(self, &why.to_string(), false);
            }
        };
        let (set, index, count) = (part.set, part.index, part.count);
        let opened = if scanned {
            format!("code scanned in the app: set {set:08x}, code {index} of {count}")
        } else {
            format!("link opened: set {set:08x}, code {index} of {count}")
        };
        let going_on = |line: String| ScanAnswer {
            line,
            finish: false,
        };
        match self.transfer.collector.take(part) {
            Taken::Added {
                have,
                count,
                dropped,
            } => {
                self.journal
                    .transfer(&format!("{opened}: accepted, {have} of {count} there"));
                let note = if let Some((had, of)) = dropped {
                    self.journal.transfer(&format!(
                        "the set before, with {had} of {of} codes, was dropped for it"
                    ));
                    NEW_SET.to_owned()
                } else {
                    String::new()
                };
                let line = if note.is_empty() {
                    format!("{have} of {count} scanned")
                } else {
                    format!("{have} of {count} scanned. {note}")
                };
                self.transfer.receiving = Receiving::Open(note);
                going_on(line)
            }
            Taken::Repeated { have, count } => {
                self.journal.transfer(&format!("{opened}: repeated"));
                // The send sheet's pages come round again, so the scanner sees a code twice
                // while others are still missing: no mistake, nothing to warn about. A link
                // opened from outside a second time is worth a word in the sheet.
                self.transfer.receiving = if scanned {
                    Receiving::Open(String::new())
                } else {
                    Receiving::Open(format!("Code {index} was scanned already."))
                };
                going_on(format!("{have} of {count} scanned"))
            }
            Taken::Conflict => {
                self.journal.transfer(&format!(
                    "{opened}: refused, other content than before; set dropped"
                ));
                self.transfer.receiving = Receiving::Failed(CONFLICT.to_owned());
                going_on(CONFLICT.to_owned())
            }
            Taken::Damaged => {
                self.journal.transfer(&format!(
                    "{opened}: accepted; set complete, checksum failed; set dropped"
                ));
                self.transfer.receiving = Receiving::Failed(DAMAGED.to_owned());
                going_on(DAMAGED.to_owned())
            }
            Taken::Complete(bytes) => {
                self.journal.transfer(&format!(
                    "{opened}: accepted; set complete, {count} codes, {} bytes, checksum holds",
                    bytes.len()
                ));
                self.transfer.receiving = Receiving::Reading;
                // "Your data" is taken while the set is read, as while a picked file is.
                self.data.finding();
                self.out.push(Command::ReadCodes(Packed(bytes)));
                ScanAnswer {
                    line: format!("All {count} scanned"),
                    finish: true,
                }
            }
        }
    }

    /// "Scan codes": from the receive row (nothing open) or the open receive sheet. Refused
    /// before the camera opens, with the sheet's texts, whenever a link would be.
    fn scan_codes(&mut self) {
        if !self.feature(Feature::PhoneTransfer) || !self.transfer.scanner {
            return;
        }
        let from_sheet = matches!(self.transfer.receiving, Receiving::Open(_));
        if self.transfer.sending != Sending::Closed || !(self.transfer.idle() || from_sheet) {
            return;
        }
        if let Some(why) = self.receive_refused() {
            self.journal
                .transfer("scanner not opened: receiving is not possible now");
            self.drop_set("receiving is not possible now");
            self.transfer.receiving = Receiving::Failed(why.to_owned());
            return;
        }
        self.out.push(Command::OpenScanner);
    }

    /// What the platform reports about its scanner: a note each, and a notice where the
    /// camera cannot be used.
    fn scanner_event(&mut self, event: ScanEvent) {
        let notice = match event {
            ScanEvent::Opened => {
                self.journal.transfer("scanner opened");
                None
            }
            ScanEvent::Denied { for_good } => {
                self.journal.transfer(if for_good {
                    "scanner not opened: camera permission refused, not to be asked again"
                } else {
                    "scanner not opened: camera permission refused"
                });
                Some((
                    TITLE_NO_CAMERA,
                    if for_good {
                        CAMERA_DENIED_FOR_GOOD
                    } else {
                        CAMERA_DENIED
                    },
                ))
            }
            ScanEvent::Closed(why) => {
                self.journal
                    .transfer(&format!("scanner closed: {}", why.note()));
                (why == Closed::CameraFailed).then_some((TITLE_SCANNER_FAILED, SCANNER_FAILED))
            }
            ScanEvent::Failed(why) => {
                self.journal.transfer(&format!("scanner not opened: {why}"));
                Some((TITLE_SCANNER_FAILED, SCANNER_FAILED))
            }
            ScanEvent::Started {
                camera,
                width,
                height,
            } => {
                self.journal.transfer(&format!(
                    "scanner camera: {camera}, pictures of {width}x{height}"
                ));
                None
            }
            // The computer's scanner stays open and says why there itself.
            ScanEvent::Trouble(trouble, detail) => {
                self.journal.transfer(&format!(
                    "scanner camera failed: {} ({detail})",
                    trouble.note()
                ));
                None
            }
            ScanEvent::Available(available) => {
                if available != self.transfer.scanner {
                    self.journal.transfer(if available {
                        "scanner available: a camera was found"
                    } else {
                        "scanner not available: no camera found"
                    });
                }
                self.transfer.scanner = available;
                None
            }
        };
        if let Some((title, text)) = notice {
            self.toasts
                .push(ToastKey::Transfer, title, text, ToastTone::Warning);
        }
    }

    /// The driver unpacked and checked a complete set (it keeps it, as a picked file), or
    /// says why it is no data set. A checked set goes on as the ordinary import does: its
    /// confirmation opens, on the Settings page.
    pub(super) fn codes_read(&mut self, read: Result<Received, String>) {
        if self.transfer.receiving != Receiving::Reading {
            // Closed meanwhile: whatever was read is let go.
            if read.is_ok() {
                self.out.push(Command::ForgetImport);
            }
            return;
        }
        match read {
            Ok(Received::Workouts(file)) => self.workouts_received(file),
            Ok(Received::Everything(preview)) => {
                self.transfer.receiving = Receiving::Closed;
                if let Some(why) = self.screen_taken() {
                    self.journal.transfer("import not offered: not now");
                    self.out.push(Command::ForgetImport);
                    self.data.nothing_picked();
                    self.transfer.receiving = Receiving::Failed(why.to_owned());
                    return;
                }
                let workouts = preview.workouts;
                self.import_ready(Ok(preview));
                if self.data.confirming() {
                    self.journal
                        .transfer(&format!("import offered: settings and {workouts} workouts"));
                    self.transfer.import_offered = true;
                } else {
                    self.journal.transfer("import not offered: refused now");
                }
                self.navigate(Page::Settings);
            }
            Err(why) => {
                self.journal
                    .transfer("set refused: no readable data set in it");
                self.data.nothing_picked();
                self.transfer.receiving = Receiving::Failed(why);
            }
        }
    }

    /// Workouts alone were read from a complete set: the import sheet of workout files opens
    /// with them on the workout library, or nothing opens and the receive sheet says why.
    fn workouts_received(&mut self, file: WorkoutFile) {
        self.transfer.receiving = Receiving::Closed;
        // Nothing is kept by the driver for these: "Your data" is free again.
        self.data.nothing_picked();
        let refused = self
            .screen_taken()
            .or_else(|| (!self.share.idle()).then_some(BUSY));
        if let Some(why) = refused {
            self.journal.transfer("import not offered: not now");
            self.transfer.receiving = Receiving::Failed(why.to_owned());
            return;
        }
        let count = file.workouts.len();
        let zones = self.zone_table().into_owned();
        if self
            .share
            .offer_received(file, self.catalogue.saved(), &zones)
        {
            self.journal.transfer(&format!(
                "import offered: {count} workouts alone, to be added"
            ));
            self.transfer.import_offered = true;
            self.navigate(Page::Workouts);
        }
    }

    /// The user answered the import confirmation (`confirmed`: "Import", refused or not).
    pub(super) fn transfer_import_answered(&mut self, confirmed: bool) {
        if std::mem::take(&mut self.transfer.import_offered) {
            self.journal.transfer(if confirmed {
                "import confirmed"
            } else {
                "import declined"
            });
        }
    }

    /// Time passed: the send sheet's pages turn, and a half-collected set is dropped after
    /// its time-out.
    pub(super) fn transfer_tick(&mut self, elapsed: Duration) {
        if let Sending::Codes {
            set,
            page,
            turning: true,
            shown,
            ..
        } = &mut self.transfer.sending
            && set.links.len() > 1
        {
            *shown = shown.saturating_add(elapsed);
            if *shown >= TURN_EVERY {
                // One page per turn, however late the tick: a stalled tick skips no code.
                *shown = Duration::ZERO;
                *page = (*page + 1) % set.links.len();
            }
        }
        if let Some((have, count)) = self.transfer.collector.tick(elapsed) {
            self.journal.transfer(&format!(
                "set dropped with {have} of {count} codes: no further code for five minutes"
            ));
            if matches!(self.transfer.receiving, Receiving::Open(_)) {
                self.transfer.receiving = Receiving::Failed(TIMED_OUT.to_owned());
            }
        }
    }
}
