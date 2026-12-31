//! What app and server say to each other: JSON over HTTPS, under [`BASE`].
//!
//! The server keeps *records*: a workout, a run or one setting, each under a [`Key`]. Every
//! write gives the record the account's next revision, so "what changed since revision n" is
//! all a device has to ask. A write names the revision it was based on; if the record moved on
//! since, the server refuses it and the device merges first ([`Written::Conflict`]).
//!
//! A deleted record stays as a tombstone, so that the other devices learn of it.

use serde::{Deserialize, Serialize};

/// The version of this protocol: part of every path.
pub const VERSION: u32 = 1;

/// What every path starts with.
pub const BASE: &str = "/v1";

/// Longest body of one record: a run of a day at one sample a second is about 2.5 MB.
pub const MAX_RECORD_BYTES: usize = 8 * 1024 * 1024;

/// Longest request or answer. A page of changes ends before it.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// How far a server's revision jumps when a backup is restored: above every revision written
/// after that backup was made.
pub const RESTORE_JUMP: u64 = 1 << 32;

/// Seconds a code that adds a device can be used, once.
pub const PAIRING_SECONDS: u64 = 5 * 60;

/// Kinds of record this version knows. A kind is text, so that a server stores those of newer
/// apps too.
pub mod kind {
    /// A saved workout.
    pub const WORKOUT: &str = "workout";
    /// A finished run with its series.
    pub const RUN: &str = "run";
    /// One setting.
    pub const SETTING: &str = "setting";
}

/// Which record: its kind and its id in that kind (a GUID in 32 hex digits, or the name of a
/// setting).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Key {
    /// One of [`kind`], or one a newer app added.
    pub kind: String,
    /// The id.
    pub id: String,
}

impl Key {
    /// The key of `id` in `kind`.
    #[must_use]
    pub fn new(kind: &str, id: impl Into<String>) -> Self {
        Self {
            kind: kind.to_owned(),
            id: id.into(),
        }
    }

    /// Whether a server takes it: short, and nothing but letters, digits, `-` and `_`.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let plain = |text: &str, max: usize| {
            (1..=max).contains(&text.len())
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        plain(&self.kind, 32) && plain(&self.id, 64)
    }
}

/// A record as the server has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// Which one.
    #[serde(flatten)]
    pub key: Key,
    /// The account's revision when it was written.
    pub rev: u64,
    /// When the user made the change, Unix milliseconds of that device.
    pub changed_ms: u64,
    /// Its content; `None`: deleted.
    pub body: Option<String>,
}

/// A change a device wants stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Write {
    /// Which record.
    #[serde(flatten)]
    pub key: Key,
    /// The revision the device last had of it; 0: none.
    pub base_rev: u64,
    /// When the user made the change, Unix milliseconds.
    pub changed_ms: u64,
    /// The new content; `None`: delete it.
    pub body: Option<String>,
}

/// `POST /changes`: what changed after a revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesRequest {
    /// The revision up to which the device has everything; 0: nothing.
    pub since: u64,
}

/// One page of changes, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    /// Which data this is: `<server>.<restore>`, both random. A server that was set up anew
    /// has another first part; one that got a backup back has another second part, and goes on
    /// counting [`RESTORE_JUMP`] above the backup's revision. So a record with a revision a
    /// device has seen is one it knows, whatever was restored
    /// ([`super::merge::State::meet`]).
    pub epoch: String,
    /// The changed records, by revision.
    pub records: Vec<Record>,
    /// Ask again with this.
    pub until: u64,
    /// Whether there is another page.
    pub more: bool,
}

/// `POST /write`: changes to store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteRequest {
    /// The data the revisions belong to; another one on the server refuses everything.
    pub epoch: String,
    /// The changes.
    pub writes: Vec<Write>,
}

/// What became of one [`Write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Written {
    /// Stored with this revision.
    Stored(u64),
    /// Another device wrote it first: ask for changes, merge and write again.
    Conflict,
}

/// The answer to a [`WriteRequest`], in its order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteResponse {
    /// One per write.
    pub results: Vec<Written>,
}

/// What a device says about itself, for the list of devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// The name the list shows.
    pub name: String,
    /// `android`, `linux`, `windows` or a later one.
    pub platform: String,
    /// A random text the app or browser made for itself once: a device that signs in again
    /// takes the place it had in the list. Never in an answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<String>,
}

/// `POST /register`: a new account, with an invite of the admin.
#[derive(Clone, Serialize, Deserialize)]
pub struct Register {
    /// The invite.
    pub invite: String,
    /// The name to sign in with.
    pub username: String,
    /// The password.
    pub password: String,
    /// The first device.
    pub device: DeviceInfo,
}

/// `POST /sign-in`.
#[derive(Clone, Serialize, Deserialize)]
pub struct SignIn {
    /// The account's name.
    pub username: String,
    /// Its password.
    pub password: String,
    /// The six digits of the authenticator app, once the server asked for them
    /// ([`ErrorCode::SecondFactor`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// This device.
    pub device: DeviceInfo,
}

/// `POST /recover`: a new password with the recovery code, for a user who forgot the old one.
/// The answer is a [`Registered`] with a new recovery code; every other device stays signed in.
#[derive(Clone, Serialize, Deserialize)]
pub struct Recover {
    /// The account's name.
    pub username: String,
    /// The recovery code.
    pub recovery: String,
    /// The password from now on.
    pub password: String,
    /// This device.
    pub device: DeviceInfo,
}

/// `POST /password` (signed in): a new password. The device's own sign-in unlocks the account's
/// key, so the old password is not needed: it may be the one forgotten.
#[derive(Clone, Serialize, Deserialize)]
pub struct NewPassword {
    /// The password from now on.
    pub password: String,
}

/// The answer to [`Register`] and [`Recover`].
#[derive(Clone, Serialize, Deserialize)]
pub struct Registered {
    /// The device is signed in.
    #[serde(flatten)]
    pub session: Session,
    /// Unlocks the account if the password is forgotten. Shown once; the server keeps only the
    /// account's key locked with it.
    pub recovery: String,
}

/// A device is signed in. The token also unlocks the account's key: the server stores the key
/// only locked, and can open it only while it answers a request of the account itself.
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    /// What the device sends as `Authorization: Bearer` from now on.
    pub token: String,
    /// The account's name.
    pub username: String,
    /// Whether the account may manage the server on its web page. It gives no access to the
    /// data of others.
    pub admin: bool,
}

/// `POST /pairing/new` (signed in): a code another device can use once.
#[derive(Clone, Serialize, Deserialize)]
pub struct PairingCode {
    /// The code.
    pub code: String,
    /// Seconds it can be used.
    pub seconds: u64,
}

/// `POST /pairing/use`: a device takes such a code; the answer is a [`Session`].
#[derive(Clone, Serialize, Deserialize)]
pub struct UsePairing {
    /// The code, from the QR code or typed.
    pub code: String,
    /// This device.
    pub device: DeviceInfo,
}

/// One signed-in device of the account, in the answer to `POST /devices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// For `POST /devices/remove`.
    pub id: String,
    /// What it said about itself.
    #[serde(flatten)]
    pub info: DeviceInfo,
    /// When it was last here, Unix milliseconds of the server.
    pub last_seen_ms: u64,
    /// Whether it is the device that asks.
    pub this: bool,
}

/// Something the account deleted and can bring back, in the answer to `POST /trash`: a device
/// does so by writing it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trashed {
    /// Which record.
    #[serde(flatten)]
    pub key: Key,
    /// When it was deleted, by the server's clock.
    pub deleted_ms: u64,
    /// What it held.
    pub body: String,
}

/// `POST /devices/remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveDevice {
    /// Its [`Device::id`].
    pub id: String,
}

/// `POST /devices/rename`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameDevice {
    /// Its [`Device::id`].
    pub id: String,
    /// What it is called from now on.
    pub name: String,
}

/// `POST /second-factor/new`: the secret to put into an authenticator app. In force once
/// `POST /second-factor/confirm` got a right code.
#[derive(Clone, Serialize, Deserialize)]
pub struct SecondFactor {
    /// The `otpauth://` text of the QR code.
    pub link: String,
    /// The secret in base32, to type.
    pub secret: String,
}

/// `POST /second-factor/confirm` and `/off`.
#[derive(Clone, Serialize, Deserialize)]
pub struct Code {
    /// The six digits.
    pub code: String,
}

/// What a refused request says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    /// Why, for the app.
    pub error: ErrorCode,
}

/// Why the server refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorCode {
    /// The request makes no sense to this server.
    BadRequest,
    /// Wrong name, password or code; which one is not said.
    WrongCredentials,
    /// The password is right; the code of the authenticator app is missing or wrong.
    SecondFactor,
    /// The server asks every account for a second factor, and this one has none: set it up on the
    /// web page.
    SecondFactorMissing,
    /// The device is not signed in (any more).
    SignedOut,
    /// The invite or the code to add a device is unknown, used or too old.
    CodeExpired,
    /// The account name is taken.
    NameTaken,
    /// The account name or the password does not meet the rules.
    NotAllowed,
    /// The revisions are of other data: ask for changes from 0.
    OtherEpoch,
    /// An administrator locked the account.
    Locked,
    /// Too many tries: wait.
    TooManyTries,
    /// Too big.
    TooBig,
    /// The backup is damaged, or the passphrase is not the one it was made with.
    BackupUnreadable,
    /// The server failed.
    Internal,
    /// One a newer server added.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    #![expect(clippy::expect_used, reason = "test code")]
    use super::*;

    #[test]
    fn a_key_is_short_and_plain() {
        assert!(Key::new(kind::SETTING, "cap-speed").is_valid());
        assert!(Key::new("k", "a".repeat(64)).is_valid());
        for bad in ["", "a/b", "a b", "ä", &"a".repeat(65)] {
            assert!(!Key::new(kind::RUN, bad).is_valid(), "{bad}");
        }
        assert!(!Key::new("", "a").is_valid());
        assert!(!Key::new(&"k".repeat(33), "a").is_valid());
    }

    #[test]
    fn the_form_on_the_wire_is_pinned() {
        let record = Record {
            key: Key::new(kind::RUN, "ab"),
            rev: 7,
            changed_ms: 9,
            body: None,
        };
        let text = serde_json::to_string(&record).expect("json");
        assert_eq!(
            text,
            r#"{"kind":"run","id":"ab","rev":7,"changed_ms":9,"body":null}"#
        );
        assert_eq!(
            serde_json::from_str::<Record>(&text).expect("record"),
            record
        );
        assert_eq!(
            serde_json::to_string(&[Written::Stored(3), Written::Conflict]).expect("json"),
            r#"[{"stored":3},"conflict"]"#
        );
    }

    #[test]
    fn an_error_of_a_newer_server_is_unknown() {
        let refusal: Refusal = serde_json::from_str(r#"{"error":"on-fire"}"#).expect("read");
        assert_eq!(refusal.error, ErrorCode::Unknown);
    }
}
