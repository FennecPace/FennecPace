//! Looking after the server: when backups are made, what became of them, and putting one back
//! while the server runs.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use fennecpace_sync::link::Fingerprint;
use fennecpace_sync::protocol::ErrorCode;
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::api::Shared;
use crate::backup::{self, DATABASE, Keep};
use crate::log;
use crate::store::Store;

const MINUTE_MS: u64 = 60 * 1000;
const DAY_MINUTES: u64 = 24 * 60;

/// Under which name the store keeps the [`Schedule`].
const SCHEDULE: &str = "backup-schedule";
/// The note with the newest backup an administrator deleted.
const DELETED: &str = "backup-deleted";

/// The uploaded backup, in the data folder.
const UPLOADED: &str = "uploaded.fpbackup.tmp";

/// When backups are made and how many stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    /// Minute of the day, in UTC.
    pub minute: u16,
    /// How many stay.
    pub keep: Keep,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            minute: 2 * 60,
            keep: Keep::default(),
        }
    }
}

impl Schedule {
    /// Whether a server takes it.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let Keep {
            days,
            weeks,
            months,
        } = self.keep;
        u64::from(self.minute) < DAY_MINUTES
            && (1..=90).contains(&days)
            && weeks <= 52
            && months <= 120
    }

    /// The last time a backup should have been made, Unix milliseconds.
    #[must_use]
    pub fn last_due_ms(&self, now_ms: u64) -> u64 {
        let now = now_ms / MINUTE_MS;
        let since = (now % DAY_MINUTES + DAY_MINUTES - u64::from(self.minute)) % DAY_MINUTES;
        now.saturating_sub(since) * MINUTE_MS
    }
}

/// A backup that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    /// When, Unix milliseconds.
    pub at_ms: u64,
    /// Why.
    pub why: String,
}

/// Where things are, and what is known about the backups.
#[derive(Default)]
pub struct Manage {
    /// The folder of the database.
    pub data: PathBuf,
    /// The folder of the backups.
    pub folder: PathBuf,
    /// What they are encrypted with; without one none are made.
    pub passphrase: Option<String>,
    /// The server's own certificate; `None` behind a proxy.
    pub fingerprint: Option<Fingerprint>,
    /// The address devices use, if it was set.
    pub address: Option<String>,
    /// When the server started, Unix milliseconds.
    pub started_ms: u64,
    /// The last backup, if it failed.
    pub failure: Mutex<Option<Failure>>,
}

impl Manage {
    /// The schedule in force.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn schedule(&self, store: &Store) -> Result<Schedule, Error> {
        Ok(store
            .note(SCHEDULE)?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    /// Another schedule.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::BadRequest`], or the database.
    pub fn set_schedule(&self, store: &Store, schedule: Schedule) -> Result<(), Error> {
        if !schedule.is_valid() {
            return Err(ErrorCode::BadRequest.into());
        }
        let text = serde_json::to_string(&schedule).map_err(std::io::Error::other)?;
        store.set_note(SCHEDULE, &text)
    }

    /// Makes a backup and removes the superseded ones. Returns its name.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotAllowed`] without a passphrase, or what failed; that is also kept in
    /// [`Manage::failure`].
    pub fn back_up(&self, store: &Store, now_ms: u64) -> Result<String, Error> {
        let pass = self.passphrase.as_ref().ok_or(ErrorCode::NotAllowed)?;
        let result = (|| {
            let name = backup::file_name(now_ms);
            backup::write(store, &self.data, pass, &self.folder.join(&name))?;
            let names: Vec<String> = self.list()?.into_iter().map(|(name, _)| name).collect();
            for old in backup::superseded(&names, self.schedule(store)?.keep) {
                std::fs::remove_file(self.folder.join(old))?;
            }
            Ok(name)
        })();
        match &result {
            Ok(name) => log::info(&format!("Backup {name}: made and read back")),
            Err(error) => log::error(&format!("BACKUP FAILED: {error}")),
        }
        *self.failure.lock().unwrap_or_else(PoisonError::into_inner) =
            result.as_ref().err().map(|error: &Error| Failure {
                at_ms: now_ms,
                why: error.to_string(),
            });
        result
    }

    /// The backups, newest first, with their sizes.
    ///
    /// # Errors
    ///
    /// The folder cannot be read.
    pub fn list(&self) -> Result<Vec<(String, u64)>, Error> {
        Ok(backup::list(&self.folder)?)
    }

    /// The path of the backup called `name`.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::BadRequest`]: not the name of a backup.
    pub fn path_of(&self, name: &str) -> Result<PathBuf, Error> {
        if backup::is_backup(name) {
            Ok(self.folder.join(name))
        } else {
            Err(ErrorCode::BadRequest.into())
        }
    }

    /// Deletes the backup called `name`. The nightly one is not made again for it.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::BadRequest`]: not the name of a backup; or the file cannot be deleted.
    pub fn delete(&self, store: &Store, name: &str) -> Result<(), Error> {
        std::fs::remove_file(self.path_of(name)?)?;
        if store.note(DELETED)?.is_none_or(|before| *before < *name) {
            store.set_note(DELETED, name)?;
        }
        store.log_change(&format!("Backup {name} deleted"));
        Ok(())
    }

    /// The name of the newest backup made, also if it was deleted since.
    fn newest(&self, store: &Store) -> Result<Option<String>, Error> {
        let there = self.list()?.into_iter().next().map(|(name, _)| name);
        Ok(there.max(store.note(DELETED)?))
    }

    /// Where an uploaded backup is put.
    #[must_use]
    pub fn uploaded(&self) -> PathBuf {
        self.data.join(UPLOADED)
    }

    /// Whether a backup is whole and opens. `name`: one in the folder, or the uploaded one;
    /// `passphrase`: another one than the server's.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::BackupUnreadable`]: it is not.
    pub fn check(&self, name: Option<&str>, passphrase: Option<&str>) -> Result<(), Error> {
        self.opened(name, passphrase).map(|_| ())
    }

    fn opened<'a>(
        &'a self,
        name: Option<&str>,
        passphrase: Option<&'a str>,
    ) -> Result<(PathBuf, &'a str), Error> {
        let path = name.map_or_else(|| Ok(self.uploaded()), |name| self.path_of(name))?;
        let pass = passphrase
            .filter(|typed| !typed.is_empty())
            .or(self.passphrase.as_deref())
            .ok_or(ErrorCode::BackupUnreadable)?;
        backup::check(&path, pass).map_err(|error| {
            log::warning(&format!(
                "A backup does not open: {}: {error}",
                path.display()
            ));
            ErrorCode::BackupUnreadable
        })?;
        Ok((path, pass))
    }

    /// Puts a backup back while the server runs; what was there is kept beside it. Arguments and
    /// errors as in [`Manage::check`].
    ///
    /// # Errors
    ///
    /// The backup does not open, or a file cannot be written: the server goes on with what it
    /// had.
    pub fn restore(
        &self,
        store: &mut Store,
        name: Option<&str>,
        passphrase: Option<&str>,
    ) -> Result<(), Error> {
        let (path, pass) = self.opened(name, passphrase)?;
        let old = std::mem::replace(store, Store::in_memory()?);
        let done = old
            .close()
            .and_then(|()| backup::restore(&path, pass, &self.data));
        match Store::open(&self.data.join(DATABASE)) {
            Ok(opened) => *store = opened,
            Err(error) => {
                // An empty store must not stand in for the real one.
                log::error(&format!("The database does not open: {error}"));
                std::process::exit(1);
            }
        }
        if name.is_none() {
            let _ = std::fs::remove_file(self.uploaded());
        }
        match &done {
            Ok(()) => log::warning(&format!(
                "All data restored from {}",
                name.unwrap_or("an uploaded backup")
            )),
            Err(error) => log::error(&format!("Restoring failed: {error}")),
        }
        done
    }
}

impl Shared {
    /// What is to do again and again: the trash, and the backup if it is due. Its name, if one
    /// was made.
    ///
    /// # Errors
    ///
    /// The backup failed.
    pub async fn nightly(&self) -> Result<Option<String>, Error> {
        let manage = std::sync::Arc::clone(&self.manage);
        self.with(move |store, now| {
            store.empty_old_trash(now)?;
            if manage.passphrase.is_none() {
                return Ok(None);
            }
            let due = backup::file_name(manage.schedule(store)?.last_due_ms(now));
            if manage.newest(store)?.is_some_and(|name| name >= due) {
                return Ok(None);
            }
            manage.back_up(store, now).map(Some)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::expect_used, reason = "test code")]
    use super::*;

    const HOUR_MS: u64 = 60 * MINUTE_MS;
    const DAY_MS: u64 = 24 * HOUR_MS;

    fn at(minute: u16) -> Schedule {
        Schedule {
            minute,
            ..Schedule::default()
        }
    }

    #[test]
    fn a_backup_is_due_at_its_minute_and_not_before() {
        let night = 100 * DAY_MS + 2 * HOUR_MS;
        assert_eq!(at(120).last_due_ms(night), night);
        assert_eq!(at(120).last_due_ms(night - 1), night - DAY_MS);
        assert_eq!(at(120).last_due_ms(night + DAY_MS - 1), night);
        assert_eq!(at(0).last_due_ms(100 * DAY_MS), 100 * DAY_MS);
        assert_eq!(at(1439).last_due_ms(0), 0, "before 1970: no panic");
    }

    #[test]
    fn a_schedule_has_limits() {
        assert!(at(1439).is_valid());
        assert!(!at(1440).is_valid());
        for (days, weeks, months, valid) in [
            (1, 0, 0, true),
            (0, 4, 12, false),
            (90, 52, 120, true),
            (91, 0, 0, false),
            (1, 53, 0, false),
            (1, 0, 121, false),
        ] {
            let keep = Keep {
                days,
                weeks,
                months,
            };
            assert_eq!(Schedule { minute: 0, keep }.is_valid(), valid, "{keep:?}");
        }
    }

    #[test]
    fn without_a_passphrase_there_is_no_backup() {
        let store = Store::in_memory().expect("store");
        assert!(matches!(
            Manage::default().back_up(&store, 0),
            Err(Error::Refused(ErrorCode::NotAllowed))
        ));
    }

    #[test]
    fn a_deleted_backup_is_gone_and_counts_as_made() {
        let folder = std::env::temp_dir().join(format!("fennecpace-delete-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("folder");
        let manage = Manage {
            folder: folder.clone(),
            ..Manage::default()
        };
        let store = Store::in_memory().expect("store");
        let (old, new) = (backup::file_name(0), backup::file_name(DAY_MS));
        for name in [&old, &new] {
            std::fs::write(folder.join(name), "x").expect("written");
        }
        manage.delete(&store, &new).expect("deleted");
        manage.delete(&store, &old).expect("deleted");
        assert!(manage.list().expect("list").is_empty());
        assert_eq!(manage.newest(&store).expect("newest"), Some(new));
        assert!(manage.delete(&store, "../fennecpace.db").is_err());
        assert!(manage.delete(&store, &old).is_err(), "twice");
        std::fs::remove_dir_all(&folder).expect("removed");
    }

    #[test]
    fn only_names_of_backups_lead_to_a_file() {
        let manage = Manage::default();
        for bad in ["", "../fennecpace.db", "/etc/passwd", "a.fpbackup"] {
            assert!(manage.path_of(bad).is_err(), "{bad}");
        }
        assert!(manage.path_of(&backup::file_name(0)).is_ok());
    }
}
