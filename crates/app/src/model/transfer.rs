//! Phone transfer (feature `phone-transfer`): where the two sheets stand. One device offers its
//! data file once on the local network ("Send to phone", a QR code), another fetches it
//! ("Receive from another device", or the code's link opened by the phone's system). The
//! protocol, its limits and its threat model are in [`crate::transfer`]; the driver does the
//! network. This module decides what is asked of it and what the user sees.
//!
//! # Sending
//!
//! [`UiIntent::SendToPhone`] asks the driver for an offer of exactly what "Export my data"
//! writes ([`Command::OfferTransfer`]); the sheet shows the code while the driver listens, and
//! follows its reports: waiting, sending, done, or why not. Closing the sheet ends the offer
//! ([`Command::EndOffer`]). Not offered during a run.
//!
//! # Receiving
//!
//! A link ([`UiIntent::OpenLink`]) is input from anywhere, so it changes nothing by itself:
//!
//! 1. It is read by [`Link::parse`]. With the feature off, during a run or a treadmill check,
//!    with a treadmill connected, or with another export or import under way, it is refused
//!    with a notice that says why, and no sheet opens over what the user is doing.
//! 2. The sheet says where the link points and asks. Only "Receive" makes the driver connect
//!    ([`Command::FetchTransfer`]).
//! 3. What arrives is checked as a data file and becomes the ordinary import's confirmation
//!    ([`super::data`]): the same sheet with the counts, the same "Import" tap, the same
//!    refusals, the same result. Nothing is written before that tap.
//!
//! Nothing here connects to a treadmill, and an import never does.

use fennecpace_core::features::Feature;

use super::data::Preview;
use super::toasts::ToastKey;
use super::types::{Command, UiIntent};
use super::view::{Page, ToastTone, TransferReceive, TransferSend, TransferView};
use super::{App, data};
use crate::transfer::link::{Link, LinkText};
use crate::transfer::send::{Ended, Progress};

/// What the driver made for an offer: the link for the code and the address shown beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    /// The link with the secret, for the QR code.
    pub link: LinkText,
    /// This device's address on the local network, as shown.
    pub address: String,
}

/// Where "Send to phone" stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Sending {
    /// The sheet is closed; nothing listens.
    #[default]
    Closed,
    /// The driver writes the data and opens the listener.
    Preparing,
    /// The code is on screen; `true`: a device is fetching right now.
    Open(Offered, bool),
    /// The other device confirmed the whole file.
    Done,
    /// The offer is over without that, or never started: why.
    Failed(String),
}

/// Where "Receive from another device" stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Receiving {
    /// The sheet is closed.
    #[default]
    Closed,
    /// The field for a pasted link is open.
    Paste,
    /// A checked link waits for the user's answer; nothing was connected.
    Ask(Link),
    /// The driver fetches from this address.
    Fetching(String),
    /// Nothing was received: why.
    Failed(String),
}

/// The two sheets of the phone transfer.
#[derive(Debug, Clone, Default)]
pub struct PhoneTransfer {
    /// This platform offers "Send to phone" (the desktop).
    can_send: bool,
    sending: Sending,
    receiving: Receiving,
}

/// Why nothing is received with the feature off.
pub const SWITCHED_OFF: &str = "Phone transfer is switched off on this device. Switch it on \
                                under Settings, About, Experimental, then scan the code again.";

/// Why nothing is received during a run.
pub const NOT_IN_A_RUN: &str = "Data cannot be received during a run. Finish the run, then \
                                scan the code again.";

/// Why nothing is received while a check is open.
pub const NOT_IN_A_CHECK: &str = "Data cannot be received during a treadmill check. Close the \
                                  check, then scan the code again.";

/// Why nothing is received or sent while "Your data" is busy.
pub const BUSY: &str = "Another export or import is under way. Finish it first.";

/// Why nothing is sent during a run.
pub const NO_SEND_IN_A_RUN: &str = "Not during a run. Finish the run first.";

const TITLE_NOT_RECEIVED: &str = "Data not received";

impl PhoneTransfer {
    /// A transfer on a platform that offers "Send to phone" (`can_send`) or only receives.
    #[must_use]
    pub fn new(can_send: bool) -> Self {
        Self {
            can_send,
            ..Self::default()
        }
    }

    /// Whether neither sheet is open.
    #[must_use]
    pub fn idle(&self) -> bool {
        self.sending == Sending::Closed && self.receiving == Receiving::Closed
    }

    /// Whether the driver is fetching for the receive sheet.
    #[must_use]
    pub const fn fetching(&self) -> bool {
        matches!(self.receiving, Receiving::Fetching(_))
    }

    /// The view of both sheets and of the two Settings rows; `enabled`: the feature is on.
    #[must_use]
    pub fn view(&self, enabled: bool) -> TransferView {
        let (send, offered, send_message) = match &self.sending {
            Sending::Closed => (TransferSend::Closed, None, ""),
            Sending::Preparing => (TransferSend::Preparing, None, ""),
            Sending::Open(offered, false) => (TransferSend::Waiting, Some(offered), ""),
            Sending::Open(offered, true) => (TransferSend::Sending, Some(offered), ""),
            Sending::Done => (TransferSend::Done, None, ""),
            Sending::Failed(why) => (TransferSend::Failed, None, why.as_str()),
        };
        let (receive, receive_from, receive_message) = match &self.receiving {
            Receiving::Closed => (TransferReceive::Closed, String::new(), ""),
            Receiving::Paste => (TransferReceive::Paste, String::new(), ""),
            Receiving::Ask(link) => (TransferReceive::Ask, link.host(), ""),
            Receiving::Fetching(from) => (TransferReceive::Fetching, from.clone(), ""),
            Receiving::Failed(why) => (TransferReceive::Failed, String::new(), why.as_str()),
        };
        TransferView {
            send_offered: enabled && self.can_send,
            receive_offered: enabled,
            send,
            send_link: offered.map(|o| o.link.clone()).unwrap_or_default(),
            send_address: offered.map(|o| o.address.clone()).unwrap_or_default(),
            send_message: send_message.to_owned(),
            receive,
            receive_from,
            receive_message: receive_message.to_owned(),
        }
    }
}

/// What the sheet says when an offer ended without a confirmed transfer.
fn ended_text(ended: Ended) -> &'static str {
    match ended {
        Ended::TimedOut => {
            "No device fetched the data within five minutes. Nothing was sent. Open \"Send to \
             phone\" again for a new code."
        }
        Ended::TooManyAttempts => {
            "Stopped after several failed attempts to fetch the data. Nothing was sent. Open \
             \"Send to phone\" again for a new code."
        }
        Ended::Unconfirmed => {
            "The data was sent, but the other device did not confirm that it arrived. Look at \
             it; if it shows nothing to import, send again."
        }
    }
}

impl App {
    /// The same model on a platform that offers "Send to phone" (the desktop) or, with
    /// `false`, only receives (the phone).
    #[must_use]
    pub fn with_phone_send(mut self, can_send: bool) -> Self {
        self.transfer = PhoneTransfer::new(can_send);
        self
    }

    /// The view of the phone transfer.
    pub(super) fn transfer_view(&self) -> TransferView {
        self.transfer.view(self.feature(Feature::PhoneTransfer))
    }

    /// Why nothing may be received now, if so: a run or its summary on screen, a check open,
    /// a treadmill connected or connecting (the ordinary import's rule), or "Your data" busy.
    fn receive_refused(&self) -> Option<&'static str> {
        if self.run.is_some() || self.finished.is_some() {
            Some(NOT_IN_A_RUN)
        } else if self.check.is_open() {
            Some(NOT_IN_A_CHECK)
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
            UiIntent::SendToPhone => self.send_to_phone(),
            UiIntent::CloseSend => {
                if self.transfer.sending != Sending::Closed {
                    self.transfer.sending = Sending::Closed;
                    self.out.push(Command::EndOffer);
                }
            }
            UiIntent::ReceiveData => {
                if self.feature(Feature::PhoneTransfer) && self.transfer.idle() {
                    self.transfer.receiving = match self.receive_refused() {
                        Some(why) => Receiving::Failed(why.to_owned()),
                        None => Receiving::Paste,
                    };
                }
            }
            UiIntent::OpenLink(text) => self.open_link(&text),
            UiIntent::AcceptTransfer => self.accept_transfer(),
            UiIntent::CloseReceive => {
                if self.transfer.fetching() {
                    // The driver lets the fetch go; "Your data" is free again.
                    self.out.push(Command::CancelFetch);
                    self.data.nothing_picked();
                }
                self.transfer.receiving = Receiving::Closed;
            }
            _ => {}
        }
    }

    fn send_to_phone(&mut self) {
        let offered = self.transfer.can_send && self.feature(Feature::PhoneTransfer);
        if !offered || !self.transfer.idle() {
            return;
        }
        if self.run.is_some() {
            self.transfer.sending = Sending::Failed(NO_SEND_IN_A_RUN.to_owned());
        } else if !self.data.idle() {
            self.transfer.sending = Sending::Failed(BUSY.to_owned());
        } else {
            self.transfer.sending = Sending::Preparing;
            self.out.push(Command::OfferTransfer {
                settings: Box::new(self.settings.clone()),
                workouts: self.catalogue.saved().to_vec(),
                devices: self.saved.list().to_vec(),
            });
        }
    }

    /// A link arrived: scanned (the phone's system opened it in the app) or pasted into the
    /// receive sheet. It only ever leads to a question.
    fn open_link(&mut self, text: &LinkText) {
        // Pasted: the sheet is open and shows the answer. From outside: a refusal is a notice
        // that covers nothing, and a sheet opens only to ask.
        let pasted = self.transfer.receiving == Receiving::Paste;
        let refuse = |app: &mut Self, why: &str| {
            if pasted {
                app.transfer.receiving = Receiving::Failed(why.to_owned());
            } else {
                app.toasts.push(
                    ToastKey::Transfer,
                    TITLE_NOT_RECEIVED,
                    why,
                    ToastTone::Warning,
                );
            }
        };
        if !self.feature(Feature::PhoneTransfer) {
            // Not even read.
            refuse(self, SWITCHED_OFF);
            return;
        }
        if !pasted && !self.transfer.idle() {
            // A sheet of the transfer is open: it is not replaced from outside.
            refuse(self, BUSY);
            return;
        }
        if let Some(why) = self.receive_refused() {
            refuse(self, why);
            return;
        }
        match Link::parse(text.expose()) {
            Ok(link) => self.transfer.receiving = Receiving::Ask(link),
            Err(why) => refuse(self, &why.to_string()),
        }
    }

    /// The user said "Receive": only now is anything connected.
    fn accept_transfer(&mut self) {
        let Receiving::Ask(link) = &self.transfer.receiving else {
            return;
        };
        let link = link.clone();
        if let Some(why) = self.receive_refused() {
            self.transfer.receiving = Receiving::Failed(why.to_owned());
            return;
        }
        self.transfer.receiving = Receiving::Fetching(link.host());
        // "Your data" is taken for the time of the fetch, as while a picked file is read.
        self.data.finding();
        self.out.push(Command::FetchTransfer(link));
    }

    /// The driver made the offer, or says why it could not.
    pub(super) fn transfer_offered(&mut self, offered: Result<Offered, String>) {
        if self.transfer.sending != Sending::Preparing {
            // Closed meanwhile: the driver was told to end it.
            return;
        }
        self.transfer.sending = match offered {
            Ok(offered) => Sending::Open(offered, false),
            Err(why) => Sending::Failed(why),
        };
    }

    /// The offer's thread reports.
    pub(super) fn transfer_progress(&mut self, progress: Progress) {
        let Sending::Open(offered, _) = &self.transfer.sending else {
            return;
        };
        self.transfer.sending = match progress {
            Progress::Waiting => Sending::Open(offered.clone(), false),
            Progress::Sending => Sending::Open(offered.clone(), true),
            Progress::Done => Sending::Done,
            Progress::Ended(ended) => Sending::Failed(ended_text(ended).to_owned()),
        };
    }

    /// The driver fetched and checked the other device's data file (it keeps it, as a picked
    /// file), or says why there is none. A checked file goes on as the ordinary import does:
    /// its confirmation opens, on the Settings page.
    pub(super) fn transfer_fetched(&mut self, fetched: Result<Preview, String>) {
        if !self.transfer.fetching() {
            // Cancelled meanwhile: whatever arrived is let go.
            if fetched.is_ok() {
                self.out.push(Command::ForgetImport);
            }
            return;
        }
        match fetched {
            Ok(preview) => {
                self.transfer.receiving = Receiving::Closed;
                if self.check.is_open() || self.run.is_some() {
                    self.out.push(Command::ForgetImport);
                    self.data.nothing_picked();
                    self.transfer.receiving = Receiving::Failed(
                        if self.check.is_open() {
                            NOT_IN_A_CHECK
                        } else {
                            NOT_IN_A_RUN
                        }
                        .to_owned(),
                    );
                    return;
                }
                self.import_ready(Ok(preview));
                self.navigate(Page::Settings);
            }
            Err(why) => {
                self.data.nothing_picked();
                self.transfer.receiving = Receiving::Failed(why);
            }
        }
    }
}
