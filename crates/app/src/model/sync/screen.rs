//! The sheet "Sync": connecting the device, the account's devices, what was deleted lately. What
//! is typed stays in the window; here are the answers to it.

use std::borrow::Cow;
use std::time::Duration;

use fennecpace_core::session::UnixMillis;
use fennecpace_sync::link::{Link, Purpose, address};
use fennecpace_sync::merge::Prefer;
use fennecpace_sync::password::Need;
use fennecpace_sync::protocol::{Device, ErrorCode};

use super::super::history::RunInfo;
use super::super::toasts::ToastKey;
use super::super::types::Command;
use super::super::view::{
    Page as AppPage, SyncError, SyncGroup, SyncPage, SyncRow, SyncView, ToastTone,
};
use super::super::{App, fields, local_time, text::counted};
use super::{Availability, Question, Status, limit_text};
use crate::sync::records;
use crate::sync::{Answer, Failure, Gone, Place, Secret, ServerRequest, Way};
use crate::transfer::link::LinkText;
use crate::transfer::scan::ScanAnswer;

/// How the user connects the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FormWay {
    /// The address and the code another device shows.
    #[default]
    Code,
    /// The whole link, pasted.
    Link,
    /// The address, name and password.
    Password,
    /// A new account: the address, an invite, a name and a password.
    Invite,
}

/// What the user typed to connect the device.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Form {
    /// Which of the fields count.
    pub way: FormWay,
    /// The server.
    pub address: String,
    /// The code or the invite.
    pub code: Secret,
    /// The pasted link.
    pub link: LinkText,
    /// The account's name.
    pub username: String,
    /// The password.
    pub password: Secret,
    /// The six digits of the authenticator app.
    pub digits: Secret,
}

/// What the user does on the sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncIntent {
    /// Open the sheet.
    Open,
    /// Close it.
    Close,
    /// From one of its pages back to the first.
    Back,
    /// Scan the QR code of another device or of the server.
    Scan,
    /// Connect with what was typed.
    Connect(Form),
    /// The server signed the device out: connect it again.
    Again,
    /// Sync now.
    Now,
    /// Show a code that adds a device.
    AddDevice,
    /// Show the devices.
    Devices,
    /// Sign this one of them out (asks first).
    RemoveDevice(i32),
    /// Show what was deleted lately.
    Trash,
    /// Bring this one of them back.
    BringBack(i32),
    /// Leave the account (asks first).
    Disconnect,
    /// The answer to the question of the sync, or about a raised limit; with the text of the
    /// question it was given to.
    Answer(bool, String),
    /// The answer to the question of the sheet itself.
    Confirm(bool),
    /// Open the server's web page.
    OpenPage,
}

/// What the sheet asks before it goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Confirm {
    /// A link says to connect to this server: a link can come from anywhere, and everything here
    /// would go to that server.
    Connect(Place, Way),
    /// The server has a certificate of its own, and no link said which.
    Certificate(Place, Way),
    /// Leave the account.
    Disconnect,
    /// Sign this device out.
    Remove(Device),
}

/// A code that adds a device.
#[derive(Debug, Clone, Default)]
struct Code {
    link: LinkText,
    code: Secret,
    left: Duration,
}

/// Where the sheet stands.
#[derive(Debug, Clone, Default)]
pub(super) struct Screen {
    page: SyncPage,
    /// The request it waits for.
    asked: Option<u64>,
    /// The run brought back that is being written.
    pub(super) storing: Option<u64>,
    /// The problem and the field it belongs to.
    error: Option<(SyncError, String)>,
    /// The server asked for the six digits.
    digits_wanted: bool,
    /// What the request under way is made with, in case the certificate has to be asked about.
    trying: Option<(Place, Way)>,
    confirm: Option<Confirm>,
    /// The server of the last link: its certificate is known.
    linked: Option<Place>,
    /// Counts the times the fields are filled in from a link.
    filled: i32,
    fill_code: Secret,
    /// The recovery code of a new account, until the user has it.
    recovery: Secret,
    code: Option<Code>,
    devices: Option<Vec<Device>>,
    gone: Option<Vec<Gone>>,
}

/// Why a request failed, in plain words.
pub(super) const fn text_of(failure: &Failure) -> &'static str {
    match failure {
        Failure::Offline => "The server does not answer. Is it on, and can this device reach it?",
        Failure::Unknown(_) => "The server's certificate is not known. Connect the device again.",
        Failure::WrongCertificate => {
            "The server has another certificate than the one this device knows. Nothing was sent. \
             If you set the server up anew, connect the device again."
        }
        Failure::Password(_) => "The password does not follow the server's rules.",
        Failure::NoServer => "There is no FennecPace server at this address.",
        Failure::Gone => "It is no longer on the server, or needs a newer FennecPace.",
        Failure::Broken => "The request could not be made on this device.",
        Failure::Refused(code) => match code {
            ErrorCode::WrongCredentials => "Wrong name or password.",
            ErrorCode::SecondFactor => "Enter the six digits of your authenticator app.",
            ErrorCode::SecondFactorMissing => {
                "This server asks for two-step sign-in. Set it up on its web page; the sync then \
                 goes on by itself."
            }
            ErrorCode::SignedOut => "This device is signed out. Connect it again.",
            ErrorCode::CodeExpired => "This code was used or is too old. Make a new one.",
            ErrorCode::NameTaken => "This name is taken.",
            ErrorCode::NotAllowed => {
                "Name: up to 32 letters, digits, dots, dashes. Password: by the server's rules."
            }
            ErrorCode::Locked => "An administrator locked this account.",
            ErrorCode::TooManyTries => "Too many tries. Wait a few minutes.",
            ErrorCode::OtherEpoch
            | ErrorCode::TooBig
            | ErrorCode::BadRequest
            | ErrorCode::BackupUnreadable
            | ErrorCode::Internal
            | ErrorCode::Unknown => "The server could not do it. Is it up to date?",
        },
    }
}

/// What to say of a new password that lacks this.
fn lacking(need: Need) -> Cow<'static, str> {
    match need {
        Need::Length(least) => format!("Use {least} to 200 characters.").into(),
        Need::Cases => "Use upper- and lower-case letters.".into(),
        Need::Digit => "Add a number.".into(),
        Need::Symbol => "Add a symbol or a space.".into(),
        Need::HardToGuess => {
            "Too easy to guess: no common word, no name, nothing like 1234 or asdasd.".into()
        }
    }
}

/// The field a failure is shown at.
const fn field_of(failure: &Failure, way: FormWay) -> SyncError {
    if matches!(way, FormWay::Link) {
        return SyncError::Link;
    }
    match failure {
        Failure::Password(_) | Failure::Refused(ErrorCode::WrongCredentials) => SyncError::Password,
        Failure::Refused(ErrorCode::NotAllowed | ErrorCode::NameTaken) => SyncError::Name,
        Failure::Refused(ErrorCode::SecondFactor) => SyncError::Digits,
        Failure::Refused(ErrorCode::CodeExpired) => SyncError::Code,
        Failure::Offline | Failure::NoServer | Failure::WrongCertificate => SyncError::Address,
        _ => SyncError::General,
    }
}

/// "ABCD EFGH IJKL": in fours, to read out and type.
fn in_fours(code: &str) -> String {
    let letters: Vec<char> = code.chars().collect();
    letters
        .chunks(4)
        .map(|four| four.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

impl App {
    /// One of the sheet's intents.
    pub(in super::super) fn sync_intent(&mut self, intent: SyncIntent) {
        if self.sync.available == Availability::None {
            return;
        }
        match intent {
            SyncIntent::Open => {
                self.open_sync_sheet();
                // A camera plugged in since the start is found here.
                self.out.push(Command::RecheckScanner);
            }
            SyncIntent::Close => self.close_sync_sheet(),
            SyncIntent::Back => {
                let filled = self.sync.screen.filled;
                self.sync.screen = Screen {
                    page: self.first_page(),
                    filled,
                    ..Screen::default()
                };
            }
            SyncIntent::Scan => {
                if self.transfer.has_scanner() && !self.run_on_screen() {
                    self.out.push(Command::OpenScanner);
                }
            }
            SyncIntent::Connect(form) => self.connect_form(&form),
            SyncIntent::Again => {
                if let Some(account) = self
                    .sync
                    .account
                    .as_ref()
                    .filter(|_| !self.sync.signed_in())
                {
                    self.sync.screen = Screen {
                        page: SyncPage::Connect,
                        linked: Some(account.place()),
                        filled: self.sync.screen.filled.wrapping_add(1),
                        ..Screen::default()
                    };
                }
            }
            SyncIntent::Now => {
                self.sync.quiet = false;
                if self.sync.connected() && !self.sync.busy() {
                    self.sync.pressed = true;
                    self.sync.tell = self.sync.screen.page == SyncPage::Closed;
                    self.sync.wait = Duration::ZERO;
                    self.sync.until_idle = false;
                    self.sync.status = Status::Fine;
                    self.sync.changed = true;
                }
            }
            SyncIntent::AddDevice => self.ask_page(SyncPage::AddDevice, ServerRequest::NewCode),
            SyncIntent::Devices => self.ask_page(SyncPage::Devices, ServerRequest::Devices),
            SyncIntent::Trash => self.ask_page(SyncPage::Trash, ServerRequest::Trash),
            SyncIntent::RemoveDevice(index) => {
                let device = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.sync.screen.devices.as_ref()?.get(i))
                    .cloned();
                self.sync.screen.confirm = device.map(|device| {
                    if device.this {
                        Confirm::Disconnect
                    } else {
                        Confirm::Remove(device)
                    }
                });
            }
            SyncIntent::BringBack(index) => {
                let key = usize::try_from(index)
                    .ok()
                    .and_then(|i| self.sync.screen.gone.as_ref()?.get(i))
                    .map(|gone| gone.key.clone());
                if let Some(key) = key {
                    if self.sync_idle() {
                        self.ask(|account| ServerRequest::BringBack(account, key));
                    } else {
                        self.sync_error(SyncError::General, "Disconnect the treadmill first.");
                    }
                }
            }
            SyncIntent::Disconnect => {
                if self.sync.connected() {
                    self.sync.screen.confirm = Some(Confirm::Disconnect);
                }
            }
            SyncIntent::Answer(yes, to) => {
                // Another question may have come up under the finger.
                if self.sync_question().is_some_and(|[_, text, ..]| text == to) {
                    self.answer_sync(yes);
                }
            }
            SyncIntent::Confirm(yes) => self.confirmed(yes),
            SyncIntent::OpenPage => {
                if let Some(account) = &self.sync.account {
                    self.out
                        .push(Command::OpenServerPage(account.address.clone()));
                }
            }
        }
    }

    const fn first_page(&self) -> SyncPage {
        if self.sync.connected() {
            SyncPage::Overview
        } else {
            SyncPage::Connect
        }
    }

    fn open_sync_sheet(&mut self) {
        if self.sync.screen.page == SyncPage::Closed {
            self.sync.screen.page = self.first_page();
        }
    }

    /// Closes the sheet and forgets what was typed and shown. A sign-in under way is let go: if
    /// it still succeeds, the device is signed out again.
    fn close_sync_sheet(&mut self) {
        self.sync.screen = Screen {
            filled: self.sync.screen.filled,
            storing: self.sync.screen.storing,
            ..Screen::default()
        };
    }

    fn sync_error(&mut self, field: SyncError, text: &str) {
        self.sync.screen.error = Some((field, text.to_owned()));
    }

    fn ask(&mut self, request: impl FnOnce(std::sync::Arc<crate::sync::Account>) -> ServerRequest) {
        let Some(account) = self.sync.account.clone() else {
            return;
        };
        if self.sync.screen.asked.is_some() {
            return;
        }
        let number = self.sync.next_number();
        self.sync.screen.asked = Some(number);
        self.sync.screen.error = None;
        self.out.push(Command::Sync(number, request(account)));
    }

    fn ask_page(
        &mut self,
        page: SyncPage,
        request: impl FnOnce(std::sync::Arc<crate::sync::Account>) -> ServerRequest,
    ) {
        if self.sync.connected() {
            self.sync.screen.page = page;
            self.ask(request);
        }
    }

    // --- connecting -----------------------------------------------------------------------

    fn connect_form(&mut self, form: &Form) {
        if self.sync.signed_in() || self.sync.screen.asked.is_some() {
            return;
        }
        self.sync.screen.error = None;
        if form.way == FormWay::Link {
            match Link::parse(form.link.expose()) {
                Some(link) => self.use_link(link, false),
                None => self.sync_error(
                    SyncError::Link,
                    "This is not a link of a FennecPace server.",
                ),
            }
            return;
        }
        let Some(address) = address(&form.address) else {
            self.sync_error(
                SyncError::Address,
                "Enter the server's address, like https://192.168.1.20:8443.",
            );
            return;
        };
        let missing = |text: &str| text.trim().is_empty();
        let named = matches!(form.way, FormWay::Password | FormWay::Invite);
        let problem = if form.way != FormWay::Password && missing(form.code.expose()) {
            Some((SyncError::Code, "Enter the code."))
        } else if named && missing(&form.username) {
            Some((SyncError::Name, "Enter the account's name."))
        } else if named && form.password.is_empty() {
            Some((SyncError::Password, "Enter the password."))
        } else {
            None
        };
        if let Some((field, text)) = problem {
            self.sync_error(field, text);
            return;
        }
        let username = form.username.trim().to_owned();
        let way = match form.way {
            FormWay::Password => Way::Password {
                username,
                password: form.password.clone(),
                digits: Some(form.digits.expose().trim())
                    .filter(|digits| !digits.is_empty())
                    .map(Secret::new),
            },
            FormWay::Invite => Way::Join {
                invite: Secret::new(form.code.expose().trim()),
                username,
                password: form.password.clone(),
            },
            FormWay::Code | FormWay::Link => Way::Code(Secret::new(form.code.expose().trim())),
        };
        let fingerprint = self
            .sync
            .screen
            .linked
            .as_ref()
            .filter(|place| place.address == address)
            .and_then(|place| place.fingerprint);
        self.try_connect(
            Place {
                address,
                fingerprint,
            },
            way,
        );
    }

    fn try_connect(&mut self, place: Place, way: Way) {
        // The list of runs is read again then, which takes too long for a belt that runs.
        if self.import_refused() || self.run_on_screen() {
            self.sync_error(SyncError::General, "Disconnect the treadmill first.");
            return;
        }
        let number = self.sync.next_number();
        self.sync.screen.asked = Some(number);
        self.sync.screen.error = None;
        self.sync.screen.trying = Some((place.clone(), way.clone()));
        self.out
            .push(Command::Sync(number, ServerRequest::Connect(place, way)));
    }

    /// A link: of a device to add (`ask`: only after the user's yes), or an invite, which fills
    /// in the form.
    fn use_link(&mut self, link: Link, ask: bool) {
        let place = Place {
            address: link.address,
            fingerprint: link.fingerprint,
        };
        match link.purpose {
            Purpose::Device => {
                let way = Way::Code(Secret::new(link.code));
                if ask {
                    self.sync.screen.confirm = Some(Confirm::Connect(place, way));
                } else {
                    self.try_connect(place, way);
                }
            }
            Purpose::Invite => {
                self.sync.screen.linked = Some(place);
                self.sync.screen.fill_code = Secret::new(link.code);
                self.sync.screen.filled = self.sync.screen.filled.wrapping_add(1);
            }
        }
    }

    /// A link that was scanned or that the system handed over; `None`: not one of a server.
    pub(in super::super) fn sync_link(&mut self, text: &LinkText) -> Option<ScanAnswer> {
        let link = text.expose().trim();
        if !["fennecpace://sync?", "fennecpace://join?"]
            .iter()
            .any(|start| link.starts_with(start))
        {
            return None;
        }
        let refused = if self.sync.available != Availability::Here {
            Some("Sync is not available in this window.")
        } else if self.sync.signed_in() {
            Some("This device is connected to a server already.")
        } else if self.run_on_screen() || self.check.is_open() {
            Some("Not now. Finish what is on the screen first.")
        } else {
            None
        };
        match (refused, Link::parse(link)) {
            (None, Some(link)) if self.sync.screen.asked.is_none() => {
                self.navigate(AppPage::Settings);
                self.sync.screen.error = None;
                self.sync.screen.page = SyncPage::Connect;
                self.use_link(link, true);
                Some(ScanAnswer {
                    line: String::new(),
                    finish: true,
                })
            }
            (refused, _) => {
                let why = refused.unwrap_or("This link cannot be read by this version.");
                self.toasts
                    .push(ToastKey::Sync, "Not connected", why, ToastTone::Warning);
                Some(ScanAnswer {
                    line: why.to_owned(),
                    finish: true,
                })
            }
        }
    }

    fn confirmed(&mut self, yes: bool) {
        let Some(confirm) = self.sync.screen.confirm.take() else {
            return;
        };
        if !yes {
            self.sync.screen.trying = None;
            return;
        }
        match confirm {
            Confirm::Connect(place, way) | Confirm::Certificate(place, way) => {
                self.try_connect(place, way);
            }
            Confirm::Disconnect => {
                self.sync_disconnect();
                self.close_sync_sheet();
            }
            Confirm::Remove(device) => {
                self.ask(|account| ServerRequest::RemoveDevice(account, device.id));
            }
        }
    }

    fn answer_sync(&mut self, yes: bool) {
        match self.sync.question.take() {
            Some(Question::Prefer) => {
                if let Some(file) = &mut self.sync.file {
                    file.state
                        .prefer(if yes { Prefer::Account } else { Prefer::Device });
                    file.settled = true;
                }
                self.sync_take_page();
            }
            Some(Question::Deletions(_)) => {
                self.sync.delete_many = Some(yes);
                self.sync_take_page();
            }
            None => self.answer_limit(yes),
        }
    }

    // --- answers --------------------------------------------------------------------------

    pub(super) fn sync_screen_answer(&mut self, number: u64, answer: Result<Answer, Failure>) {
        if self.sync.screen.asked != Some(number) {
            // The user closed the sheet meanwhile: the device is not to stay in the account.
            if let Ok(Answer::Connected(account, _)) = answer {
                let number = self.sync.next_number();
                self.out.push(Command::Sync(
                    number,
                    ServerRequest::Leave((*account).into()),
                ));
            }
            return;
        }
        self.sync.screen.asked = None;
        let trying = self.sync.screen.trying.take();
        match answer {
            Ok(Answer::Connected(account, recovery)) => {
                if recovery.is_some() {
                    // A new account has nothing to go on from.
                    self.sync.file = None;
                }
                self.sync_connected(*account);
                let page = if recovery.is_some() {
                    SyncPage::Recovery
                } else {
                    SyncPage::Overview
                };
                self.sync.screen = Screen {
                    page,
                    recovery: recovery.unwrap_or_default(),
                    filled: self.sync.screen.filled.wrapping_add(1),
                    ..Screen::default()
                };
            }
            Ok(Answer::Code(code, seconds)) => self.show_code(code, seconds),
            Ok(Answer::Devices(mut devices)) => {
                // The apps, then the browsers, each the last seen first as they came.
                devices.sort_by_key(is_browser);
                self.sync.screen.devices = Some(devices);
            }
            Ok(Answer::Removed) => self.ask(ServerRequest::Devices),
            Ok(Answer::Trash(gone)) => self.sync.screen.gone = Some(gone),
            Ok(Answer::Back(key, back)) => {
                if !self.sync_idle() {
                    self.sync_error(SyncError::General, "Disconnect the treadmill first.");
                } else if self.sync_bring_back(&key, back) {
                    if let Some(gone) = &mut self.sync.screen.gone {
                        gone.retain(|gone| gone.key != key);
                    }
                } else {
                    self.sync_error(SyncError::General, text_of(&Failure::Gone));
                }
            }
            Ok(_) => self.sync_error(SyncError::General, text_of(&Failure::NoServer)),
            Err(failure) => self.connect_failed_with(&failure, trying),
        }
    }

    fn connect_failed_with(&mut self, failure: &Failure, trying: Option<(Place, Way)>) {
        let Some((place, way)) = trying else {
            if *failure == Failure::Refused(ErrorCode::SignedOut) {
                self.sync.status = Status::SignedOut;
            }
            self.sync_error(SyncError::General, text_of(failure));
            return;
        };
        if let Failure::Unknown(print) = failure {
            let place = Place {
                fingerprint: Some(*print),
                ..place
            };
            self.sync.screen.confirm = Some(Confirm::Certificate(place, way));
            return;
        }
        // The certificate the user agreed to is not asked about again.
        self.sync.screen.linked = Some(place);
        let (form, had_digits) = match &way {
            Way::Code(_) => (FormWay::Code, false),
            Way::Password { digits, .. } => (FormWay::Password, digits.is_some()),
            Way::Join { .. } => (FormWay::Invite, false),
        };
        let second = *failure == Failure::Refused(ErrorCode::SecondFactor);
        self.sync.screen.digits_wanted |= second;
        let text = if second && had_digits {
            "This code is wrong or too old. Enter the one shown now.".into()
        } else if let Failure::Password(need) = failure {
            lacking(*need)
        } else {
            text_of(failure).into()
        };
        self.sync_error(field_of(failure, form), &text);
    }

    fn show_code(&mut self, code: Secret, seconds: u64) {
        let Some(place) = self.sync.account.as_ref().map(|account| account.place()) else {
            return;
        };
        let link = Link {
            purpose: Purpose::Device,
            code: code.expose().to_owned(),
            fingerprint: place.fingerprint,
            address: place.address,
        };
        self.sync.screen.code = Some(Code {
            link: LinkText::new(link.to_text()),
            code,
            left: Duration::from_secs(seconds),
        });
    }

    pub(super) fn sync_screen_stored(
        &mut self,
        number: u64,
        stored: Result<Vec<(RunInfo, std::path::PathBuf)>, String>,
    ) {
        if self.sync.screen.storing != Some(number) {
            return;
        }
        self.sync.screen.storing = None;
        match stored {
            Ok(runs) => {
                self.sync_take_runs(runs, &[]);
                self.sync.changed |= self.sync.connected();
            }
            Err(why) => self.sync_error(SyncError::General, &format!("Not stored: {why}.")),
        }
    }

    pub(super) fn sync_screen_tick(&mut self, elapsed: Duration) {
        if let Some(code) = &mut self.sync.screen.code {
            code.left = code.left.saturating_sub(elapsed);
            if code.left.is_zero() {
                self.sync.screen.code = None;
            }
        }
    }

    // --- view -----------------------------------------------------------------------------

    fn moment(&self, at_ms: u64) -> String {
        let at = UnixMillis(at_ms);
        let clock = local_time::civil(at, self.utc_offset);
        let time = format!("{:02}:{:02}", clock.hour, clock.minute);
        if local_time::day_number(at, self.utc_offset)
            == local_time::day_number(self.now, self.utc_offset)
        {
            format!("today, {time}")
        } else {
            format!("{}, {time}", local_time::date(at, self.utc_offset))
        }
    }

    /// A sync is over: said in a toast after the first of this device, and after one that was
    /// asked for with the sheet closed.
    pub(super) fn sync_tell(&mut self, first: bool) {
        if !std::mem::take(&mut self.sync.tell) && !first {
            return;
        }
        let standing = self.sync_standing();
        self.toasts.push(
            ToastKey::Sync,
            standing.headline,
            &standing.text,
            if standing.trouble {
                ToastTone::Warning
            } else {
                ToastTone::Info
            },
        );
    }

    /// How the sync stands: whether everything is synced, and if not, why.
    fn sync_standing(&self) -> Standing {
        let sync = &self.sync;
        let calm = |headline, text| Standing {
            headline,
            text,
            trouble: false,
            in_step: false,
        };
        let trouble = |headline, text| Standing {
            trouble: true,
            ..calm(headline, text)
        };
        let last = sync
            .file
            .as_ref()
            .and_then(|file| file.synced_ms)
            .map(|at| format!("Last synced {}.", self.moment(at)));
        let known = last.clone().unwrap_or_default();
        if sync.question.is_some() || self.held_limit().is_some() {
            return trouble("Needs your answer", known);
        }
        if sync.at_work() {
            return calm("Syncing…", known);
        }
        match &sync.status {
            Status::Fine if !sync.skipped.is_empty() => trouble(
                "Not everything is synced",
                format!(
                    "{} cannot be sent: too big, or the file cannot be read. {known}",
                    counted(sync.skipped.len(), "run", "runs")
                ),
            ),
            // About to go out.
            Status::Fine if sync.unsent => calm("Syncing…", known),
            Status::Fine => {
                let Some(last) = last else {
                    return calm(
                        "Not synced yet",
                        "The first sync starts by itself.".to_owned(),
                    );
                };
                let newer = sync
                    .file
                    .as_ref()
                    .map_or(0, |file| file.state.held().count());
                if newer > 0 {
                    return calm(
                        "Not everything is synced",
                        format!(
                            "{} from another device cannot be read. Update FennecPace on this \
                             device. {last}",
                            counted(newer, "change", "changes")
                        ),
                    );
                }
                let text = match sync.counts {
                    Some((workouts, runs)) => format!(
                        "{}, {} and your settings. {last}",
                        counted(workouts, "workout", "workouts"),
                        counted(runs, "run", "runs")
                    ),
                    None => last,
                };
                Standing {
                    in_step: true,
                    ..calm("Everything is synced", text)
                }
            }
            Status::Waiting => calm(
                "Waiting",
                "Changes from other devices come once the treadmill is disconnected.".to_owned(),
            ),
            Status::Failed(why) => trouble("Not synced", format!("{why} {known}")),
            Status::SignedOut => trouble(
                "Signed out",
                "This device is signed out. Your data stays here.".to_owned(),
            ),
            Status::Locked => trouble(
                "Account locked",
                "An administrator locked the account. Your data stays here.".to_owned(),
            ),
        }
    }

    /// The question of the sync: title, text, yes, no.
    fn sync_question(&self) -> Option<[String; 4]> {
        match self.sync.question {
            Some(Question::Prefer) => Some([
                "Whose settings?".to_owned(),
                "The settings here and in the account differ. Workouts and runs of both are kept."
                    .to_owned(),
                "The account's".to_owned(),
                "This device's".to_owned(),
            ]),
            Some(Question::Deletions(n)) => Some([
                "Delete here too?".to_owned(),
                format!(
                    "Another device deleted {}. Keep them, and the other devices get them back.",
                    counted(n, "workout or run", "workouts and runs")
                ),
                "Delete".to_owned(),
                "Keep".to_owned(),
            ]),
            None => {
                let (record, asked) = self.held_limit()?;
                let (title, here) = match record.key.id.as_str() {
                    records::CAP_SPEED => {
                        ("Raise the speed limit?", i64::from(self.settings.cap_speed))
                    }
                    records::RAMP_RATE => {
                        ("Change speed faster?", i64::from(self.settings.ramp_rate))
                    }
                    _ => (
                        "Raise the incline limit?",
                        i64::from(self.settings.cap_incline),
                    ),
                };
                let [asked, here] =
                    [asked, here].map(|value| limit_text(&record.key, value, &self.settings));
                Some([
                    title.to_owned(),
                    format!(
                        "Another device raised it to {asked}. Here it is {here}. What you choose \
                         applies to every device."
                    ),
                    format!("Raise to {asked}"),
                    format!("Keep {here}"),
                ])
            }
        }
    }

    fn sync_confirm(&self) -> Option<[String; 4]> {
        let text = |title: &str, text: String, yes: &str| {
            [title.to_owned(), text, yes.to_owned(), "Cancel".to_owned()]
        };
        Some(match self.sync.screen.confirm.as_ref()? {
            Confirm::Connect(place, _) => text(
                "Connect to this server?",
                format!(
                    "{}\n\nYour workouts, settings and runs will be sent there. Only connect to a \
                     server you trust.",
                    place.address
                ),
                "Connect",
            ),
            Confirm::Certificate(place, _) => text(
                "Is this your server?",
                format!(
                    "{} made its own certificate. Compare it with the line \"Certificate\" in the \
                     server's log:\n\n{}",
                    place.address,
                    place
                        .fingerprint
                        .map_or_else(String::new, |print| in_fours(&print.to_hex()))
                ),
                "It is the same",
            ),
            Confirm::Disconnect => text(
                "Disconnect this device?",
                "Workouts, settings and runs stay on this device and on the server. They are no \
                 longer kept the same."
                    .to_owned(),
                "Disconnect",
            ),
            Confirm::Remove(device) => text(
                "Remove this device?",
                format!(
                    "{} is signed out. What is on it stays there.",
                    device.info.name
                ),
                "Remove",
            ),
        })
    }

    pub(in super::super) fn sync_view(&self) -> SyncView {
        let sync = &self.sync;
        let screen = &sync.screen;
        let connected = sync.connected();
        let standing = if connected {
            self.sync_standing()
        } else {
            Standing::default()
        };
        let row = match sync.available {
            Availability::None => String::new(),
            Availability::OtherWindow => "Another window of FennecPace does the sync.".to_owned(),
            Availability::Unreadable => {
                "The file of the sync cannot be read. A newer FennecPace may have written it."
                    .to_owned()
            }
            Availability::Here if connected => standing.line(),
            Availability::Here => {
                "Keep workouts, settings and runs the same on all your devices, with a server of \
                 your own."
                    .to_owned()
            }
        };
        let question = connected.then(|| self.sync_question()).flatten();
        let (error, error_text) = screen
            .error
            .clone()
            .unwrap_or((SyncError::None, String::new()));
        SyncView {
            offered: sync.available != Availability::None,
            can_open: sync.available == Availability::Here,
            connected,
            signed_in: sync.signed_in(),
            row,
            trouble: standing.trouble,
            page: screen.page,
            busy: screen.asked.is_some(),
            syncing: sync.at_work(),
            account: sync
                .account
                .as_ref()
                .map_or_else(String::new, |account| account.username.clone()),
            server: sync
                .account
                .as_ref()
                .map_or_else(String::new, |account| account.address.clone()),
            headline: standing.headline.to_owned(),
            status: standing.text,
            in_step: standing.in_step,
            can_answer: sync.question.is_some() || !self.import_refused(),
            question: question.unwrap_or_default(),
            confirm: self.sync_confirm().unwrap_or_default(),
            confirm_danger: matches!(
                screen.confirm,
                Some(Confirm::Disconnect | Confirm::Remove(_))
            ),
            error,
            error_text,
            digits_wanted: screen.digits_wanted,
            scan_offered: self.transfer.has_scanner(),
            filled: screen.filled,
            fill_address: screen
                .linked
                .as_ref()
                .map_or_else(String::new, |place| place.address.clone()),
            fill_code: screen.fill_code.clone(),
            recovery: Secret::new(in_fours(screen.recovery.expose())),
            code_link: screen
                .code
                .as_ref()
                .map_or_else(LinkText::default, |code| code.link.clone()),
            code_text: screen.code.as_ref().map_or_else(Secret::default, |code| {
                Secret::new(in_fours(code.code.expose()))
            }),
            code_left: screen.code.as_ref().map_or_else(String::new, |code| {
                let left = code.left.as_secs();
                format!("{}:{:02}", left / 60, left % 60)
            }),
            loaded: match screen.page {
                SyncPage::Devices => screen.devices.is_some(),
                SyncPage::Trash => screen.gone.is_some(),
                _ => true,
            },
            devices: screen
                .devices
                .iter()
                .flatten()
                .scan(None, |above, device| {
                    let group = is_browser(device);
                    let first = above.replace(group) != Some(group);
                    Some((device, first))
                })
                .map(|(device, first)| SyncRow {
                    starts: match (first, is_browser(device)) {
                        (false, _) => SyncGroup::None,
                        (true, false) => SyncGroup::Apps,
                        (true, true) => SyncGroup::Browsers,
                    },
                    title: device.info.name.clone(),
                    note: if device.this {
                        format!("{}, this device", system(&device.info.platform))
                    } else if is_browser(device) {
                        format!("Last here {}", self.moment(device.last_seen_ms))
                    } else {
                        format!(
                            "{}, last here {}",
                            system(&device.info.platform),
                            self.moment(device.last_seen_ms)
                        )
                    },
                })
                .collect(),
            gone: screen
                .gone
                .iter()
                .flatten()
                .map(|gone| SyncRow {
                    starts: SyncGroup::None,
                    title: gone.run.as_ref().map_or_else(
                        || gone.name.clone(),
                        |run| {
                            format!(
                                "Run, {}, {}",
                                local_time::date(run.start, run.utc_offset.or(self.utc_offset)),
                                fields::distance_text(run.distance)
                            )
                        },
                    ),
                    note: format!("Deleted {}", self.moment(gone.deleted_ms)),
                })
                .collect(),
        }
    }
}

/// How the sync stands.
#[derive(Debug, Default)]
struct Standing {
    /// In a few words.
    headline: &'static str,
    /// More about it; may be empty.
    text: String,
    /// The user has to do something.
    trouble: bool,
    /// Everything here is on the server, and the other way round.
    in_step: bool,
}

impl Standing {
    /// Both in one line, for the row in Settings.
    fn line(&self) -> String {
        let end = if self.headline.ends_with('…') {
            ""
        } else {
            "."
        };
        format!("{}{end} {}", self.headline, self.text)
            .trim_end()
            .to_owned()
    }
}

/// Whether it is a browser on the server's page, not the app.
fn is_browser(device: &Device) -> bool {
    device.info.platform == "web"
}

/// A platform's name as people write it.
fn system(platform: &str) -> &str {
    match platform {
        "android" => "Android",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    }
}
