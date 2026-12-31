//! What a device remembers of the sync with a server: `sync.json` next to the settings file.
//!
//! It is there only while the device is connected, or was and has more runs than are kept
//! without a server ([`SyncFile::account`] is then empty). It holds the token that signs the
//! device in: only the user can read the file (on Unix by its mode, on Windows by its folder),
//! and it goes into no export and no debug file.

use std::io;
use std::path::Path;

use fennecpace_sync::merge::State;
use serde::{Deserialize, Serialize};

use super::{Loaded, check_version, load_with, write_private};
use crate::sync::Account;

/// File name inside the settings directory.
pub const FILE_NAME: &str = "sync.json";

/// File name of what a server recognises this installation by when it signs in again. It stays
/// when the device is disconnected.
pub const INSTALL_FILE: &str = "device-id";

/// Held by the window that syncs: a second one on the same files leaves it alone.
pub const LOCK: &str = ".sync.lock";

/// The format this version writes and reads.
pub const FORMAT_VERSION: u32 = 1;

/// The file's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct SyncFile {
    version: u32,
    /// The version of the app that wrote it.
    pub app: String,
    /// The server and the sign-in; `None`: disconnected, and the runs stay all.
    pub account: Option<Account>,
    /// What this device and the server agreed on.
    pub state: State,
    /// The first sync is over: whose settings win is settled.
    pub settled: bool,
    /// When the last sync ended well, Unix milliseconds.
    pub synced_ms: Option<u64>,
}

impl SyncFile {
    /// The file of a device just connected to `account`, or (`None`) disconnected.
    #[must_use]
    pub fn new(account: Option<Account>) -> Self {
        Self {
            version: FORMAT_VERSION,
            app: env!("CARGO_PKG_VERSION").to_owned(),
            account,
            state: State::default(),
            settled: false,
            synced_ms: None,
        }
    }

    /// The same file in the hands of this version of the app: after an update everything is
    /// asked for again, as this version may take what the one before could not.
    #[must_use]
    pub fn in_this_version(mut self) -> Self {
        if self.app != env!("CARGO_PKG_VERSION") {
            env!("CARGO_PKG_VERSION").clone_into(&mut self.app);
            self.state.from_the_start();
        }
        self
    }
}

/// Reads the file at `path`. A damaged one is moved aside, one from a newer version is left.
#[must_use]
pub fn load(path: &Path) -> Loaded<SyncFile> {
    load_with(path, |text| {
        if let Err(newer) = check_version(text, FORMAT_VERSION, FORMAT_VERSION)? {
            return Ok(Err(newer));
        }
        serde_json::from_str::<SyncFile>(text)
            .map(|file| Ok(file.in_this_version()))
            // The parser's own words could quote the token.
            .map_err(|e| format!("line {}, column {}", e.line(), e.column()))
    })
}

/// Writes the file, for the user's eyes only.
///
/// # Errors
///
/// Any I/O error; the old file is then left as it was.
pub fn save(path: &Path, file: &SyncFile) -> io::Result<()> {
    let text = serde_json::to_string(file).map_err(io::Error::other)?;
    write_private(path, text)
}

/// What this installation of the app calls itself towards a server: random, made at the first
/// call and kept in [`INSTALL_FILE`] in `dir`. `None` if it can be neither read nor kept.
#[must_use]
pub fn install(dir: &Path) -> Option<String> {
    let path = dir.join(INSTALL_FILE);
    let read = std::fs::read_to_string(&path).unwrap_or_default();
    if let Ok(id) = u128::from_str_radix(read.trim(), 16) {
        return Some(format!("{id:032x}"));
    }
    let id = format!("{:032x}", crate::ids::guid());
    write_private(&path, id.clone()).ok().map(|()| id)
}

/// Takes the lock next to the file at `path`, for as long as the file returned is open. `None`:
/// where files cannot be locked at all.
///
/// # Errors
///
/// Another window has it.
pub fn lock(path: &Path) -> io::Result<Option<std::fs::File>> {
    let path = path.with_file_name(LOCK);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(io::ErrorKind::WouldBlock.into()),
        Err(std::fs::TryLockError::Error(_)) => Ok(None),
    }
}

/// Removes the file.
///
/// # Errors
///
/// It is there and cannot be removed.
pub fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;
    use crate::persist::tests::temp_dir;
    use crate::sync::Secret;

    fn file() -> SyncFile {
        SyncFile::new(Some(Account {
            address: "https://nas.local:8443".to_owned(),
            fingerprint: Some("ab".repeat(32)),
            username: "ada".to_owned(),
            token: Secret::new("the-token"),
        }))
    }

    #[test]
    fn an_installation_keeps_what_it_calls_itself() {
        let dir = temp_dir();
        let id = install(&dir).expect("made");
        assert_eq!(id.len(), 32);
        assert_eq!(install(&dir), Some(id.clone()));
        assert_ne!(install(&temp_dir()), Some(id.clone()), "another one");
        std::fs::write(dir.join(INSTALL_FILE), "damaged").expect("written");
        let new = install(&dir).expect("made again");
        assert_ne!(new, id);
        assert_eq!(install(&dir), Some(new));
        // A file where the folder should be.
        assert_eq!(install(&dir.join(INSTALL_FILE)), None);
    }

    #[test]
    fn it_reads_back_and_only_the_user_can_read_it() {
        let dir = temp_dir();
        let path = dir.join(FILE_NAME);
        // Also over a file others could read, and a left temporary one.
        std::fs::write(&path, "old").expect("written");
        std::fs::write(dir.join("sync.json.tmp"), "old").expect("written");
        save(&path, &file()).expect("saved");
        let Loaded::Read(read) = load(&path) else {
            panic!("not read");
        };
        assert_eq!(read, file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path)
                .expect("there")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        remove(&path).expect("removed");
        remove(&path).expect("nothing there is no error");
        assert!(matches!(load(&path), Loaded::Missing));
    }

    #[test]
    fn the_token_is_never_printed() {
        assert!(!format!("{:?}", file()).contains("the-token"));
        let dir = temp_dir();
        let path = dir.join(FILE_NAME);
        let text = serde_json::to_string(&file()).expect("json");
        std::fs::write(
            &path,
            text.replace("\"settled\":false", "\"settled\":\"the-token\""),
        )
        .expect("written");
        let loaded = load(&path);
        assert!(matches!(
            loaded,
            Loaded::Corrupt {
                backup: Some(_),
                ..
            }
        ));
        assert!(!format!("{loaded:?}").contains("the-token"));
    }

    #[test]
    fn after_an_update_everything_is_asked_for_again() {
        let mut old = serde_json::to_value(file()).expect("json");
        old["state"]["since"] = 7.into();
        let same: SyncFile = serde_json::from_value(old.clone()).expect("read");
        assert_eq!(same.in_this_version().state.since(), 7);
        old["app"] = "0.0.1".into();
        let updated: SyncFile = serde_json::from_value(old).expect("read");
        let updated = updated.in_this_version();
        assert_eq!(updated.state.since(), 0);
        assert_eq!(updated.app, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn a_newer_file_is_left_alone() {
        let dir = temp_dir();
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, r#"{"version":2}"#).expect("written");
        assert!(matches!(load(&path), Loaded::Newer { version: 2 }));
        assert!(path.exists());
    }
}
