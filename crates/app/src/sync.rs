//! Sync with the user's own server: workouts, settings and runs stay the same on every device
//! that is connected to it.
//!
//! Nothing here runs, and nothing goes over the network, before the user connects the device.
//! The parts:
//!
//! - [`records`]: what a workout, a run and a setting look like on the server.
//! - [`client`]: the requests, over HTTPS only, to a server known by its certificate.
//! - [`worker`]: the threads that make the requests and write the files. The driver's loop, which
//!   carries Stop, never waits for them.
//! - `model::sync`: when to sync, and what to do with what comes back.
//! - [`crate::persist::sync`]: what is remembered between two starts.

pub mod client;
pub mod records;
pub mod worker;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use fennecpace_core::session::RunId;
use fennecpace_sync::link::Fingerprint;
use fennecpace_sync::merge::Outgoing;
use fennecpace_sync::password::Need;
use fennecpace_sync::protocol::{Changes, Device, ErrorCode, Key, Written};
use serde::{Deserialize, Serialize};

use crate::model::history::RunInfo;

/// A password, a code or a token. It prints as nothing but that it is one, so it can be in
/// intents, commands and logs of them.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// Wraps the text.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text: for the request, the file and the screen that shows it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether there is no text.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Where a server is, and how it is recognised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// `https://name[:port][/path]`, see [`fennecpace_sync::link::address`].
    pub address: String,
    /// Exactly this certificate; `None`: checked as browsers do.
    pub fingerprint: Option<Fingerprint>,
}

/// The server and this device's sign-in there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The server, as in [`Place::address`].
    pub address: String,
    /// The SHA-256 of its certificate in hex, if it is known by that.
    pub fingerprint: Option<String>,
    /// The account's name.
    pub username: String,
    /// Signs the device in.
    pub token: Secret,
}

impl Account {
    /// Where its server is. A fingerprint that cannot be read matches no certificate: it is
    /// never taken for "none".
    #[must_use]
    pub fn place(&self) -> Place {
        Place {
            address: self.address.clone(),
            fingerprint: self
                .fingerprint
                .as_deref()
                .map(|hex| Fingerprint::from_hex(hex).unwrap_or(Fingerprint([0; 32]))),
        }
    }
}

/// How a device gets into an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// With a code another device or the server's page shows.
    Code(Secret),
    /// With the account's name and password.
    Password {
        /// The name.
        username: String,
        /// The password.
        password: Secret,
        /// The six digits of the authenticator app, once asked for.
        digits: Option<Secret>,
    },
    /// With an invite: a new account.
    Join {
        /// The invite.
        invite: Secret,
        /// The name of the new account.
        username: String,
        /// Its password.
        password: Secret,
    },
}

/// The content of a record to send.
#[derive(Clone, PartialEq, Eq)]
pub enum Content {
    /// None: it is deleted.
    Deleted,
    /// This text: a workout or a setting.
    Text(String),
    /// This run's file. The driver makes a [`Content::File`] of it.
    Run(RunId),
    /// What is in this file.
    File(PathBuf),
}

impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Deleted => "Deleted",
            Self::Text(_) => "Text(..)",
            Self::Run(_) | Self::File(_) => "Run(..)",
        })
    }
}

/// One change to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// What the merge says about it.
    pub out: Outgoing,
    /// Its content.
    pub content: Content,
}

/// A request to a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerRequest {
    /// Get this device into an account.
    Connect(Place, Way),
    /// What changed after this revision.
    Changes(Arc<Account>, u64),
    /// Store these changes, as many of them as fit into one message.
    Write(Arc<Account>, String, Vec<Item>),
    /// A code that adds a device.
    NewCode(Arc<Account>),
    /// The account's devices.
    Devices(Arc<Account>),
    /// Sign this device out for good.
    RemoveDevice(Arc<Account>, String),
    /// What was deleted lately.
    Trash(Arc<Account>),
    /// The content of one deleted record.
    BringBack(Arc<Account>, Key),
    /// Sign this device itself out.
    Leave(Arc<Account>),
}

/// A run that came from the server, checked and ready to be written to its file.
#[derive(Clone, PartialEq, Eq)]
pub struct FetchedRun {
    /// What the list shows of it.
    pub info: RunInfo,
    /// The content of its file.
    pub text: Arc<str>,
}

impl fmt::Debug for FetchedRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FetchedRun({} bytes)", self.text.len())
    }
}

/// One page of changes. The runs are apart: their records hold no content, so that the merge
/// has nothing big to look at.
#[derive(Clone, PartialEq, Eq)]
pub struct Page {
    /// The changes.
    pub changes: Changes,
    /// The runs among them that this version can read.
    pub runs: BTreeMap<Key, FetchedRun>,
}

impl fmt::Debug for Page {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Page({} records until {})",
            self.changes.records.len(),
            self.changes.until
        )
    }
}

/// A deleted record, as the list of them shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gone {
    /// Which one.
    pub key: Key,
    /// When it was deleted, Unix milliseconds of the server.
    pub deleted_ms: u64,
    /// The name of a workout; "" for a run.
    pub name: String,
    /// When a run started, with the offset of local time there.
    pub run: Option<RunInfo>,
}

/// The answer to a [`ServerRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The device is in the account; a new account comes with its recovery code.
    Connected(Box<Account>, Option<Secret>),
    /// To [`ServerRequest::Changes`].
    Changes(Box<Page>),
    /// To [`ServerRequest::Write`]: what was sent, what became of it, and what cannot be sent (the
    /// file is gone, or it is too big).
    Written {
        /// The changes sent.
        sent: Vec<Outgoing>,
        /// The server's answer to each.
        results: Vec<Written>,
        /// Those left out.
        skipped: Vec<Key>,
    },
    /// A code and how many seconds it can be used.
    Code(Secret, u64),
    /// The devices.
    Devices(Vec<Device>),
    /// The device was signed out.
    Removed,
    /// What was deleted lately, the last first.
    Trash(Vec<Gone>),
    /// The content of a deleted workout or run.
    Back(Key, Restored),
    /// This device is signed out.
    Left,
}

/// A deleted record's content.
#[derive(Clone, PartialEq, Eq)]
pub enum Restored {
    /// A run.
    Run(Box<FetchedRun>),
    /// A workout.
    Workout(String),
}

impl fmt::Debug for Restored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Run(_) => "Run(..)",
            Self::Workout(_) => "Workout(..)",
        })
    }
}

/// Why a request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The server's own refusal.
    Refused(ErrorCode),
    /// The new password lacks this; the account was not made.
    Password(Need),
    /// No answer: no network, no such name, nobody listening, too slow.
    Offline,
    /// The certificate cannot be checked as browsers do, because the server made it itself.
    /// Nothing was sent. What it is known by, so that the user can compare it.
    Unknown(Fingerprint),
    /// Another certificate than the one this server is known by. Nothing was sent.
    WrongCertificate,
    /// Something answers, but not such a server.
    NoServer,
    /// The record is not there (any more), or cannot be read by this version.
    Gone,
    /// The thread that should have asked could not.
    Broken,
}

/// What the worker says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The answer to the request with this number.
    Answer(u64, Result<Answer, Failure>),
    /// The runs of the job with this number are in their files, or why not.
    Stored(u64, Result<Vec<(RunInfo, PathBuf)>, String>),
    /// The state could not be saved.
    NotSaved(String),
}

/// What a device is called in the account's list: the computer's name, or the phone's model.
#[must_use]
pub fn device_name() -> String {
    let name = if cfg!(target_os = "android") {
        std::process::Command::new("getprop")
            .arg("ro.product.model")
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    } else if cfg!(windows) {
        std::env::var("COMPUTERNAME").ok()
    } else {
        std::fs::read_to_string("/etc/hostname").ok()
    };
    let name: String = name
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    if name.is_empty() {
        "FennecPace".to_owned()
    } else {
        name
    }
}

/// The system, as [`fennecpace_sync::protocol::DeviceInfo::platform`] names it.
pub const PLATFORM: &str = if cfg!(target_os = "android") {
    "android"
} else if cfg!(windows) {
    "windows"
} else {
    "linux"
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_print_as_nothing() {
        let way = Way::Password {
            username: "ada".to_owned(),
            password: Secret::new("hunter2"),
            digits: Some(Secret::new("123456")),
        };
        let text = format!("{way:?}");
        assert!(!text.contains("hunter2") && !text.contains("123456"));
    }

    #[test]
    fn a_damaged_fingerprint_is_not_none() {
        let account = Account {
            address: "https://a".to_owned(),
            fingerprint: Some("nonsense".to_owned()),
            username: String::new(),
            token: Secret::default(),
        };
        assert!(account.place().fingerprint.is_some());
    }

    #[test]
    fn a_device_has_a_name_a_server_takes() {
        assert!((1..=40).contains(&device_name().chars().count()));
    }
}
