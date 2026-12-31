//! Accounts, devices and records in one SQLite file.
//!
//! What is readable in the file: account names, names of devices, times, sizes, the kinds and
//! ids of records and which are deleted, the pictures people give their accounts,
//! and how the web page shows them times. Contents, and the secrets of the second factor, are
//! sealed with the account's key ([`crate::keys`]). Codes that add a device are kept in memory
//! only, as they unlock an account.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read as _, Write as _};
use std::path::Path;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use fennecpace_sync::password::Rules;
use fennecpace_sync::protocol::{
    Changes, Device, DeviceInfo, ErrorCode, Key, MAX_RECORD_BYTES, PAIRING_SECONDS, PairingCode,
    RESTORE_JUMP, Record, Recover, Register, Registered, SecondFactor, Session, SignIn, Trashed,
    WriteRequest, WriteResponse, Written,
};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::keys::{self, AccountKey, from_password, from_secret, second_factor};
use crate::log;

/// The layout of the database this version writes.
const LAYOUT: i64 = 1;

/// The largest picture of an account. The page sends a small square of about a tenth of it.
pub const MAX_PICTURE_BYTES: usize = 64 * 1024;

/// A page of changes ends once it holds this much.
const PAGE_BYTES: usize = 4 * 1024 * 1024;

/// Days an invite can be used.
const INVITE_DAYS: u64 = 7;

/// Days a deleted record can be brought back.
pub const TRASH_DAYS: u64 = 30;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The platform a browser signs in with, on the server's own web page.
pub const WEB: &str = "web";

/// A browser that did nothing for this long is signed out.
pub const WEB_IDLE_MS: u64 = 12 * 60 * 60 * 1000;

/// The same for a browser that is to be remembered.
pub const WEB_KEPT_MS: u64 = 30 * DAY_MS;

/// How exactly it is stored when a device was here.
const SEEN_STEP_MS: u64 = 60 * 1000;

/// Wrong tries for one name before it has to wait.
const FREE_TRIES: u32 = 5;
/// Longest wait after wrong tries.
const MAX_WAIT_MS: u64 = 15 * 60 * 1000;

const SCHEMA: &str = "
CREATE TABLE meta (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    admin INTEGER NOT NULL,
    locked INTEGER NOT NULL DEFAULT 0,
    created_ms INTEGER NOT NULL,
    rev INTEGER NOT NULL DEFAULT 0,
    salt BLOB NOT NULL,
    password_check BLOB NOT NULL,
    key_by_password BLOB NOT NULL,
    recovery_check BLOB NOT NULL,
    key_by_recovery BLOB NOT NULL,
    second_factor BLOB,
    second_factor_on INTEGER NOT NULL DEFAULT 0,
    second_factor_step INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    token_check BLOB NOT NULL UNIQUE,
    key_by_token BLOB NOT NULL,
    name TEXT NOT NULL,
    platform TEXT NOT NULL,
    seen_ms INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX devices_by_account ON devices(account);
CREATE TABLE records (
    account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    rev INTEGER NOT NULL,
    changed_ms INTEGER NOT NULL,
    body BLOB,
    PRIMARY KEY (account, kind, id)
);
CREATE UNIQUE INDEX records_by_rev ON records(account, rev);
CREATE TABLE trash (
    account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    deleted_ms INTEGER NOT NULL,
    body BLOB NOT NULL,
    PRIMARY KEY (account, kind, id)
);
CREATE TABLE invites (code_check BLOB PRIMARY KEY, until_ms INTEGER NOT NULL) WITHOUT ROWID;
";

/// Made at every start, so that a database from before it gets it too.
const PICTURES: &str = "
CREATE TABLE IF NOT EXISTS pictures (
    account INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    jpeg BLOB NOT NULL
);
";

/// Made at every start as well.
const LOOKS: &str = "
CREATE TABLE IF NOT EXISTS looks (
    account INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    date TEXT NOT NULL,
    clock TEXT NOT NULL,
    zone TEXT NOT NULL
);
";

/// Made at every start as well: the browsers that stay signed in for [`WEB_KEPT_MS`].
const KEPT: &str = "
CREATE TABLE IF NOT EXISTS kept (
    device TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE
) WITHOUT ROWID;
";

/// Made at every start as well: how a device is recognised that signs in again. Not what it
/// said, only a check of that and the account, so that nobody can tell two accounts on one
/// device.
const INSTALLS: &str = "
CREATE TABLE IF NOT EXISTS installs (
    device TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    install_check BLOB NOT NULL UNIQUE
) WITHOUT ROWID;
";

/// How the web page shows times to an account, in every browser. Empty: not chosen, the browser's
/// own way.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Look {
    /// The order of day, month and year, one of [`DATE_ORDERS`].
    pub date: String,
    /// `24` or `12` hours.
    pub clock: String,
    /// The time zone, by its IANA name.
    pub zone: String,
}

/// What of a [`Look`] is chosen anew. The rest stays, whatever the browser that asks believes it is.
#[derive(Debug, Default, Deserialize)]
pub struct ChangeLook {
    date: Option<String>,
    clock: Option<String>,
    zone: Option<String>,
}

/// The orders of a date the page knows.
const DATE_ORDERS: [&str; 4] = ["dots", "slashes", "american", "iso"];

/// Longest name of a time zone.
const MAX_ZONE: usize = 64;

/// A device that proved who it is, with its account's key, for one request.
pub struct Signed {
    account: i64,
    device: String,
    name: String,
    admin: bool,
    key: AccountKey,
}

impl Signed {
    /// The account's name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether it may manage the server.
    #[must_use]
    pub const fn is_admin(&self) -> bool {
        self.admin
    }
}

/// An account as an administrator sees it: nothing of its content.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AccountRow {
    /// Its number, for the other calls.
    pub id: i64,
    /// Its name.
    pub name: String,
    /// Whether it may manage the server.
    pub admin: bool,
    /// Whether it is locked.
    pub locked: bool,
    /// Whether it has a second factor.
    pub second_factor: bool,
    /// Signed-in devices.
    pub devices: u32,
    /// When one of them was here last; `None`: never, or none is left.
    pub seen_ms: Option<u64>,
    /// Bytes its records take.
    pub bytes: u64,
    /// Its picture, a JPEG file in Base64.
    pub picture: Option<String>,
}

struct Pairing {
    account: i64,
    key: AccountKey,
    until_ms: u64,
}

#[derive(Default)]
struct Tries {
    wrong: u32,
    wait_until_ms: u64,
}

/// The server's data.
pub struct Store {
    db: Connection,
    pairings: HashMap<[u8; 32], Pairing>,
    tries: HashMap<String, Tries>,
    /// The administrator whose request is under way, for the log.
    acting: Option<String>,
}

fn integer(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn whole(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn guid() -> Result<String, Error> {
    Ok(format!("{:032x}", u128::from_be_bytes(keys::random()?)))
}

fn squeezed(text: &str) -> Result<Vec<u8>, Error> {
    let mut to = DeflateEncoder::new(Vec::new(), Compression::default());
    to.write_all(text.as_bytes())?;
    Ok(to.finish()?)
}

fn unsqueezed(bytes: &[u8]) -> Result<String, Error> {
    let limit = u64::try_from(MAX_RECORD_BYTES).unwrap_or(u64::MAX);
    let mut text = String::new();
    DeflateDecoder::new(bytes)
        .take(limit)
        .read_to_string(&mut text)?;
    Ok(text)
}

/// The note with what new passwords need.
const PASSWORD_RULES: &str = "password-rules";
/// Whether every account needs a second factor: "yes" or anything else.
const SECOND_FACTOR_REQUIRED: &str = "second-factor-required";

/// Where a sealed record belongs: it cannot be passed off as another's.
fn place(account: i64, key: &Key) -> String {
    format!("{account}/{}/{}", key.kind, key.id)
}

fn name_allowed(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// What a device says about itself, cut to what a list can show.
fn shown(text: &str, chars: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(chars)
        .collect()
}

impl Store {
    /// Opens the database at `path`, or makes it.
    ///
    /// # Errors
    ///
    /// It cannot be opened, or is from a newer server.
    pub fn open(path: &Path) -> Result<Self, Error> {
        Self::with(Connection::open(path)?)
    }

    /// A database in memory, for tests.
    ///
    /// # Errors
    ///
    /// As [`Store::open`].
    pub fn in_memory() -> Result<Self, Error> {
        Self::with(Connection::open_in_memory()?)
    }

    fn with(mut db: Connection) -> Result<Self, Error> {
        db.pragma_update(None, "journal_mode", "WAL")?;
        // Every write is on the disk before a device hears that it is stored.
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        // What is deleted is gone from the file too.
        db.pragma_update(None, "secure_delete", true)?;
        let layout: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if layout > LAYOUT {
            return Err(Error::Newer(layout));
        }
        if layout == 0 {
            let tx = db.transaction()?;
            tx.execute_batch(SCHEMA)?;
            set_epoch(&tx, &format!("{}.{}", guid()?, guid()?))?;
            tx.pragma_update(None, "user_version", LAYOUT)?;
            tx.commit()?;
        }
        db.execute_batch(PICTURES)?;
        db.execute_batch(LOOKS)?;
        db.execute_batch(KEPT)?;
        db.execute_batch(INSTALLS)?;
        Ok(Self {
            db,
            pairings: HashMap::new(),
            tries: HashMap::new(),
            acting: None,
        })
    }

    /// Whose request the next changes are, for the log.
    pub(crate) fn act_as(&mut self, name: Option<&str>) {
        self.acting = name.map(str::to_owned);
    }

    /// Writes a change into the log, with the administrator who made it.
    pub(crate) fn log_change(&self, text: &str) {
        match &self.acting {
            Some(by) => log::info(&format!("{text} (by {by})")),
            None => log::info(text),
        }
    }

    fn name_of(&self, account: i64) -> Result<String, Error> {
        Ok(self
            .db
            .query_row("SELECT name FROM accounts WHERE id = ?1", [account], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or_default())
    }

    /// Copies the database to a new file at `path`, whole although it is in use.
    ///
    /// # Errors
    ///
    /// The database, or the file.
    pub fn copy_to(&self, path: &Path) -> Result<(), Error> {
        crate::backup::copy_database(&self.db, path)
    }

    /// Closes the database, with everything in its one file.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn close(self) -> Result<(), Error> {
        self.db.pragma_update(None, "journal_mode", "DELETE")?;
        self.db.close().map_err(|(_, e)| e)?;
        Ok(())
    }

    /// Which data this is ([`Changes::epoch`]).
    ///
    /// # Errors
    ///
    /// The database.
    pub fn epoch(&self) -> Result<String, Error> {
        Ok(self
            .db
            .query_row("SELECT value FROM meta WHERE name = 'epoch'", [], |row| {
                row.get(0)
            })?)
    }

    /// Which data an account's devices sync with: the server, the account in it, and after the
    /// dot the backup it came from. The account belongs to it because a deleted one can be made
    /// anew under the same name: its devices then start over instead of taking the new, empty
    /// account for the one they were in step with.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn account_epoch(&self, who: &Signed) -> Result<String, Error> {
        let epoch = self.epoch()?;
        let (server, restored) = epoch.split_once('.').unwrap_or((&epoch, ""));
        Ok(format!("{server}-{}.{restored}", who.account))
    }

    /// This database is a backup that was just put back: the devices compare anew, and every
    /// revision from now on is above those they know.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn was_restored(&mut self) -> Result<(), Error> {
        let epoch = self.epoch()?;
        let server = epoch.split('.').next().unwrap_or_default();
        let tx = self.db.transaction()?;
        set_epoch(&tx, &format!("{server}.{}", guid()?))?;
        tx.execute(
            "UPDATE accounts SET rev = rev + ?1",
            [integer(RESTORE_JUMP)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Whether there is no account yet: the first one needs no invite and is an administrator.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn is_new(&self) -> Result<bool, Error> {
        Ok(!self
            .db
            .query_row("SELECT EXISTS (SELECT 1 FROM accounts)", [], |row| {
                row.get::<_, bool>(0)
            })?)
    }

    /// What the server keeps for itself under `name`.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn note(&self, name: &str) -> Result<Option<String>, Error> {
        Ok(self
            .db
            .query_row("SELECT value FROM meta WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .optional()?)
    }

    /// Keeps `value` under `name`.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn set_note(&self, name: &str, value: &str) -> Result<(), Error> {
        self.db.execute(
            "INSERT OR REPLACE INTO meta (name, value) VALUES (?1, ?2)",
            [name, value],
        )?;
        Ok(())
    }

    /// What new passwords need.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn password_rules(&self) -> Result<Rules, Error> {
        Ok(self
            .note(PASSWORD_RULES)?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    /// Other rules, for passwords set from now on.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::BadRequest`], or the database.
    pub fn set_password_rules(&self, rules: Rules) -> Result<(), Error> {
        if !rules.is_valid() {
            return Err(ErrorCode::BadRequest.into());
        }
        let text = serde_json::to_string(&rules).map_err(std::io::Error::other)?;
        self.set_note(PASSWORD_RULES, &text)?;
        self.log_change("Password rules changed");
        Ok(())
    }

    /// Whether every account needs a second factor; not unless an administrator said so.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn second_factor_required(&self) -> Result<bool, Error> {
        Ok(self.note(SECOND_FACTOR_REQUIRED)?.as_deref() == Some("yes"))
    }

    /// Asks every account for a second factor, or no longer.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn require_second_factor(&self, on: bool) -> Result<(), Error> {
        self.set_note(SECOND_FACTOR_REQUIRED, if on { "yes" } else { "no" })?;
        let now = if on { "now" } else { "no longer" };
        self.log_change(&format!("Two-step sign-in is {now} required"));
        Ok(())
    }

    /// Whether the account has to set up a second factor before anything else.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn lacks_second_factor(&self, who: &Signed) -> Result<bool, Error> {
        Ok(self.second_factor_required()? && !self.has_second_factor(who)?)
    }

    fn password_allowed(&self, password: &str, name: &str) -> Result<bool, Error> {
        Ok(self.password_rules()?.lacks(password, name).is_none())
    }

    /// Bytes of the database.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn bytes(&self) -> Result<u64, Error> {
        let number = |name| {
            self.db
                .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
        };
        Ok(whole(number("page_count")?) * whole(number("page_size")?))
    }

    // Accounts and signing in.

    /// A code for one new account.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn invite(&mut self, now_ms: u64) -> Result<String, Error> {
        let code = keys::code::<16>()?;
        self.db
            .execute("DELETE FROM invites WHERE until_ms < ?1", [integer(now_ms)])?;
        self.db.execute(
            "INSERT INTO invites (code_check, until_ms) VALUES (?1, ?2)",
            params![
                from_secret(&code).check,
                integer(now_ms + INVITE_DAYS * DAY_MS)
            ],
        )?;
        self.log_change("Invite made");
        Ok(code)
    }

    /// Makes an account. The first one of a server needs no invite: `setup` says that the
    /// request came with the code the server printed at its first start.
    ///
    /// # Errors
    ///
    /// Refused: the invite, the name or the password; or the database.
    pub fn register(
        &mut self,
        request: &Register,
        setup: bool,
        now_ms: u64,
    ) -> Result<Registered, Error> {
        if !name_allowed(&request.username)
            || !self.password_allowed(&request.password, &request.username)?
        {
            return Err(ErrorCode::NotAllowed.into());
        }
        let first = setup && self.is_new()?;
        let invite = from_secret(&keys::typed_code(&request.invite)).check;
        if !first {
            let valid = self
                .db
                .query_row(
                    "SELECT 1 FROM invites WHERE code_check = ?1 AND until_ms >= ?2",
                    params![invite, integer(now_ms)],
                    |_| Ok(()),
                )
                .optional()?;
            valid.ok_or(ErrorCode::CodeExpired)?;
        }
        let key = AccountKey::new()?;
        let salt = keys::random::<16>()?;
        let password = from_password(&request.password, &salt)?;
        let recovery = keys::code::<25>()?;
        let by_recovery = from_secret(&recovery);
        let tx = self.db.transaction()?;
        let added = tx.execute(
            "INSERT OR IGNORE INTO accounts (name, admin, created_ms, salt, password_check, \
             key_by_password, recovery_check, key_by_recovery) \
             VALUES (?1, ?2, ?3, ?4, ?5, x'', ?6, x'')",
            params![
                request.username,
                first,
                integer(now_ms),
                salt,
                password.check,
                by_recovery.check
            ],
        )?;
        if added == 0 {
            return Err(ErrorCode::NameTaken.into());
        }
        let account = tx.last_insert_rowid();
        tx.execute(
            "UPDATE accounts SET key_by_password = ?2, key_by_recovery = ?3 WHERE id = ?1",
            params![
                account,
                key.locked(&password.lock, account)?,
                key.locked(&by_recovery.lock, account)?
            ],
        )?;
        tx.execute("DELETE FROM invites WHERE code_check = ?1", [invite])?;
        let token = add_device(&tx, account, &key, &request.device, now_ms)?;
        tx.commit()?;
        log::info(&format!("New account: {}", request.username));
        Ok(Registered {
            session: Session {
                token,
                username: request.username.clone(),
                admin: first,
            },
            recovery,
        })
    }

    fn may_try(&self, name: &str, now_ms: u64) -> Result<(), Error> {
        match self.tries.get(&name.to_ascii_lowercase()) {
            Some(tries) if tries.wait_until_ms > now_ms => Err(ErrorCode::TooManyTries.into()),
            _ => Ok(()),
        }
    }

    /// Counts a wrong try: after the free ones, each doubles the wait.
    fn wrong(&mut self, name: &str, now_ms: u64) {
        let known = self
            .db
            .query_row("SELECT name FROM accounts WHERE name = ?1", [name], |r| {
                r.get::<_, String>(0)
            })
            .optional();
        // What was typed may be a password in the wrong field: only a name that exists is named.
        log::warning(&match known {
            Ok(Some(name)) => format!("Wrong password or code for {name}"),
            _ => "Sign-in tried with a name nobody has".to_owned(),
        });
        self.tries.retain(|_, tries| {
            tries.wait_until_ms + MAX_WAIT_MS > now_ms || tries.wrong <= FREE_TRIES
        });
        // Names nobody has cost memory too.
        if self.tries.len() > 10_000 {
            self.tries.clear();
        }
        let tries = self.tries.entry(name.to_ascii_lowercase()).or_default();
        tries.wrong = tries.wrong.saturating_add(1);
        if let Some(over) = tries.wrong.checked_sub(FREE_TRIES) {
            let wait = 1000_u64 << over.min(20);
            tries.wait_until_ms = now_ms + wait.min(MAX_WAIT_MS);
        }
    }

    fn right(&mut self, name: &str) {
        self.tries.remove(&name.to_ascii_lowercase());
    }

    /// Signs a device in with name, password and, where it is on, the second factor.
    ///
    /// # Errors
    ///
    /// Refused, or the database.
    pub fn sign_in(&mut self, request: &SignIn, now_ms: u64) -> Result<Session, Error> {
        let (account, key) = self.check_password(
            &request.username,
            &request.password,
            request.code.as_deref(),
            now_ms,
        )?;
        self.session(account, &key, &request.device, now_ms)
    }

    fn check_password(
        &mut self,
        name: &str,
        password: &str,
        code: Option<&str>,
        now_ms: u64,
    ) -> Result<(i64, AccountKey), Error> {
        self.may_try(name, now_ms)?;
        let found = self
            .db
            .query_row(
                "SELECT id, salt, password_check, key_by_password, locked FROM accounts \
                 WHERE name = ?1",
                [name],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, Vec<u8>>(3)?,
                        row.get::<_, bool>(4)?,
                    ))
                },
            )
            .optional()?;
        // As much work for a name nobody has: the time does not tell which names exist.
        let salt = found.as_ref().map_or(&[0; 16][..], |f| &f.1);
        let given = from_password(password, salt)?;
        let Some((account, _, check, locked_key, locked)) =
            found.filter(|f| keys::same(&f.2, &given.check))
        else {
            self.wrong(name, now_ms);
            return Err(ErrorCode::WrongCredentials.into());
        };
        debug_assert_eq!(check.len(), given.check.len());
        if locked {
            return Err(ErrorCode::Locked.into());
        }
        let key = AccountKey::unlock(&given.lock, account, &locked_key)?;
        self.check_second_factor(account, &key, name, code, now_ms)?;
        self.right(name);
        Ok((account, key))
    }

    fn check_second_factor(
        &mut self,
        account: i64,
        key: &AccountKey,
        name: &str,
        code: Option<&str>,
        now_ms: u64,
    ) -> Result<(), Error> {
        let (on, sealed, last): (bool, Option<Vec<u8>>, i64) = self.db.query_row(
            "SELECT second_factor_on, second_factor, second_factor_step FROM accounts \
             WHERE id = ?1",
            [account],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let (true, Some(sealed)) = (on, sealed) else {
            return Ok(());
        };
        let code = code.ok_or(ErrorCode::SecondFactor)?;
        let secret = key.data().open(&format!("{account}/second"), &sealed)?;
        let Some(step) = second_factor::check(&secret, code, now_ms, whole(last)) else {
            self.wrong(name, now_ms);
            return Err(ErrorCode::SecondFactor.into());
        };
        self.db.execute(
            "UPDATE accounts SET second_factor_step = ?2 WHERE id = ?1",
            params![account, integer(step)],
        )?;
        Ok(())
    }

    fn session(
        &mut self,
        account: i64,
        key: &AccountKey,
        device: &DeviceInfo,
        now_ms: u64,
    ) -> Result<Session, Error> {
        let tx = self.db.transaction()?;
        let token = add_device(&tx, account, key, device, now_ms)?;
        let (username, admin) = tx.query_row(
            "SELECT name, admin FROM accounts WHERE id = ?1",
            [account],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        tx.commit()?;
        let with = if device.platform == WEB {
            "a browser".to_owned()
        } else {
            format!("the app on {}", shown(&device.platform, 20))
        };
        log::info(&format!("{username} signed in with {with}"));
        Ok(Session {
            token,
            username,
            admin,
        })
    }

    /// A new password with the recovery code. The code is used up and a new one given; the
    /// second factor is switched off, as whoever needs this may have lost the phone with it.
    ///
    /// # Errors
    ///
    /// Refused, or the database.
    pub fn recover(&mut self, request: &Recover, now_ms: u64) -> Result<Registered, Error> {
        if !self.password_allowed(&request.password, &request.username)? {
            return Err(ErrorCode::NotAllowed.into());
        }
        self.may_try(&request.username, now_ms)?;
        let given = from_secret(&keys::typed_code(&request.recovery));
        let found = self
            .db
            .query_row(
                "SELECT id, recovery_check, key_by_recovery, locked FROM accounts WHERE name = ?1",
                [&request.username],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((account, _, locked_key, locked)) =
            found.filter(|f| keys::same(&f.1, &given.check))
        else {
            self.wrong(&request.username, now_ms);
            return Err(ErrorCode::WrongCredentials.into());
        };
        if locked {
            return Err(ErrorCode::Locked.into());
        }
        let key = AccountKey::unlock(&given.lock, account, &locked_key)?;
        self.set_password(account, &key, &request.password)?;
        let recovery = self.new_recovery(account, &key)?;
        self.db.execute(
            "UPDATE accounts SET second_factor = NULL, second_factor_on = 0 WHERE id = ?1",
            [account],
        )?;
        self.right(&request.username);
        log::warning(&format!(
            "{} set a new password with the recovery code",
            self.name_of(account)?
        ));
        Ok(Registered {
            session: self.session(account, &key, &request.device, now_ms)?,
            recovery,
        })
    }

    fn set_password(&self, account: i64, key: &AccountKey, password: &str) -> Result<(), Error> {
        let salt = keys::random::<16>()?;
        let made = from_password(password, &salt)?;
        self.db.execute(
            "UPDATE accounts SET salt = ?2, password_check = ?3, key_by_password = ?4 \
             WHERE id = ?1",
            params![account, salt, made.check, key.locked(&made.lock, account)?],
        )?;
        Ok(())
    }

    /// A new password, from a signed-in device.
    ///
    /// # Errors
    ///
    /// The password is not allowed, or the database.
    pub fn change_password(&self, who: &Signed, password: &str) -> Result<(), Error> {
        if !self.password_allowed(password, &who.name)? {
            return Err(ErrorCode::NotAllowed.into());
        }
        self.set_password(who.account, &who.key, password)?;
        log::info(&format!("{} changed the password", who.name));
        Ok(())
    }

    fn new_recovery(&self, account: i64, key: &AccountKey) -> Result<String, Error> {
        let recovery = keys::code::<25>()?;
        let made = from_secret(&recovery);
        self.db.execute(
            "UPDATE accounts SET recovery_check = ?2, key_by_recovery = ?3 WHERE id = ?1",
            params![account, made.check, key.locked(&made.lock, account)?],
        )?;
        Ok(recovery)
    }

    /// A new recovery code, from a signed-in device; the old one no longer works.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn change_recovery(&self, who: &Signed) -> Result<String, Error> {
        let code = self.new_recovery(who.account, &who.key)?;
        log::info(&format!("{} made a new recovery code", who.name));
        Ok(code)
    }

    /// Who sends this token.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::SignedOut`], [`ErrorCode::Locked`], or the database.
    pub fn signed(&self, token: &str, now_ms: u64) -> Result<Signed, Error> {
        let given = from_secret(token);
        self.sign_out_idle_browsers(now_ms)?;
        let (device, account, locked_key, name, admin, locked) = self
            .db
            .query_row(
                "SELECT d.id, d.account, d.key_by_token, a.name, a.admin, a.locked \
                 FROM devices d JOIN accounts a ON a.id = d.account WHERE d.token_check = ?1",
                [given.check],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, bool>(4)?,
                        row.get::<_, bool>(5)?,
                    ))
                },
            )
            .optional()?
            .ok_or(ErrorCode::SignedOut)?;
        if locked {
            return Err(ErrorCode::Locked.into());
        }
        // Devices ask every few seconds, and every write goes to the disk.
        self.db.execute(
            "UPDATE devices SET seen_ms = ?2 WHERE id = ?1 AND ABS(?2 - seen_ms) >= ?3",
            params![device, integer(now_ms), integer(SEEN_STEP_MS)],
        )?;
        Ok(Signed {
            account,
            device,
            name,
            admin,
            key: AccountKey::unlock(&given.lock, account, &locked_key)?,
        })
    }

    fn sign_out_idle_browsers(&self, now_ms: u64) -> Result<(), Error> {
        self.db.execute(
            "DELETE FROM devices WHERE platform = ?1 AND seen_ms < \
             CASE WHEN id IN (SELECT device FROM kept) THEN ?3 ELSE ?2 END",
            params![
                WEB,
                integer(now_ms.saturating_sub(WEB_IDLE_MS)),
                integer(now_ms.saturating_sub(WEB_KEPT_MS)),
            ],
        )?;
        Ok(())
    }

    /// Keeps this browser signed in for [`WEB_KEPT_MS`] after its last use.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn keep(&self, who: &Signed) -> Result<(), Error> {
        self.db.execute(
            "INSERT OR IGNORE INTO kept (device) VALUES (?1)",
            [&who.device],
        )?;
        Ok(())
    }

    /// Whether the account has a second factor in force.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn has_second_factor(&self, who: &Signed) -> Result<bool, Error> {
        Ok(self.db.query_row(
            "SELECT second_factor_on FROM accounts WHERE id = ?1",
            [who.account],
            |row| row.get(0),
        )?)
    }

    /// Lets only an administrator pass, with a second factor where the server asks for one.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotAllowed`], [`ErrorCode::SecondFactorMissing`], or the database.
    pub fn managing(&self, who: &Signed) -> Result<(), Error> {
        if !who.admin {
            return Err(ErrorCode::NotAllowed.into());
        }
        if self.lacks_second_factor(who)? {
            return Err(ErrorCode::SecondFactorMissing.into());
        }
        Ok(())
    }

    // More devices.

    /// A code that signs one more device in, once, for [`PAIRING_SECONDS`].
    ///
    /// # Errors
    ///
    /// No random bytes.
    pub fn new_pairing(&mut self, who: Signed, now_ms: u64) -> Result<PairingCode, Error> {
        self.pairings
            .retain(|_, p| p.until_ms >= now_ms && p.account != who.account);
        let code = keys::code::<12>()?;
        self.pairings.insert(
            from_secret(&code).check,
            Pairing {
                account: who.account,
                key: who.key,
                until_ms: now_ms + PAIRING_SECONDS * 1000,
            },
        );
        Ok(PairingCode {
            code,
            seconds: PAIRING_SECONDS,
        })
    }

    /// Signs a device in with such a code.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::CodeExpired`], or the database.
    pub fn use_pairing(
        &mut self,
        code: &str,
        device: &DeviceInfo,
        now_ms: u64,
    ) -> Result<Session, Error> {
        let pairing = self
            .pairings
            .remove(&from_secret(&keys::typed_code(code)).check)
            .filter(|p| p.until_ms >= now_ms)
            .ok_or(ErrorCode::CodeExpired)?;
        let locked = self
            .db
            .query_row(
                "SELECT locked FROM accounts WHERE id = ?1",
                [pairing.account],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .ok_or(ErrorCode::CodeExpired)?;
        if locked {
            return Err(ErrorCode::Locked.into());
        }
        self.session(pairing.account, &pairing.key, device, now_ms)
    }

    /// The account's devices, the last seen first.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn devices(&self, who: &Signed) -> Result<Vec<Device>, Error> {
        let mut query = self.db.prepare(
            "SELECT id, name, platform, seen_ms FROM devices WHERE account = ?1 \
             ORDER BY seen_ms DESC, id",
        )?;
        let rows = query.query_map([who.account], |row| {
            let id: String = row.get(0)?;
            Ok(Device {
                this: id == who.device,
                id,
                info: DeviceInfo {
                    name: row.get(1)?,
                    platform: row.get(2)?,
                    install: None,
                },
                last_seen_ms: whole(row.get(3)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// How many records of each kind the account has.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn counts(&self, who: &Signed) -> Result<BTreeMap<String, u64>, Error> {
        let mut query = self.db.prepare(
            "SELECT kind, COUNT(*) FROM records \
             WHERE account = ?1 AND body IS NOT NULL GROUP BY kind",
        )?;
        let rows = query.query_map([who.account], |row| Ok((row.get(0)?, whole(row.get(1)?))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The account's picture, a JPEG file in Base64.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn picture(&self, who: &Signed) -> Result<Option<String>, Error> {
        let jpeg: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT jpeg FROM pictures WHERE account = ?1",
                [who.account],
                |row| row.get(0),
            )
            .optional()?;
        Ok(jpeg.map(|jpeg| base64(&jpeg)))
    }

    /// Gives the account a picture, a JPEG file; an empty one takes it away. Administrators see
    /// it beside the name, so it is not sealed with the account's key.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::TooBig`] above [`MAX_PICTURE_BYTES`], [`ErrorCode::BadRequest`] for something
    /// else than a JPEG file, or the database.
    pub fn set_picture(&self, who: &Signed, jpeg: &[u8]) -> Result<(), Error> {
        if jpeg.is_empty() {
            self.db
                .execute("DELETE FROM pictures WHERE account = ?1", [who.account])?;
            return Ok(());
        }
        if jpeg.len() > MAX_PICTURE_BYTES {
            return Err(ErrorCode::TooBig.into());
        }
        if !jpeg.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Err(ErrorCode::BadRequest.into());
        }
        self.db.execute(
            "INSERT OR REPLACE INTO pictures (account, jpeg) VALUES (?1, ?2)",
            params![who.account, jpeg],
        )?;
        Ok(())
    }

    /// How the web page shows times to the account.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn look(&self, who: &Signed) -> Result<Look, Error> {
        let look = self
            .db
            .query_row(
                "SELECT date, clock, zone FROM looks WHERE account = ?1",
                [who.account],
                |row| {
                    Ok(Look {
                        date: row.get(0)?,
                        clock: row.get(1)?,
                        zone: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(look.unwrap_or_default())
    }

    /// Changes how the web page shows times to the account.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::BadRequest`] for what the page does not offer, or the database.
    pub fn change_look(&self, who: &Signed, change: ChangeLook) -> Result<(), Error> {
        let zone = |zone: &str| {
            zone.len() <= MAX_ZONE
                && zone
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
        };
        if change
            .date
            .as_deref()
            .is_some_and(|date| !DATE_ORDERS.contains(&date))
            || change
                .clock
                .as_deref()
                .is_some_and(|clock| !["24", "12"].contains(&clock))
            || change.zone.as_deref().is_some_and(|name| !zone(name))
        {
            return Err(ErrorCode::BadRequest.into());
        }
        let now = self.look(who)?;
        self.db.execute(
            "INSERT OR REPLACE INTO looks (account, date, clock, zone) VALUES (?1, ?2, ?3, ?4)",
            params![
                who.account,
                change.date.unwrap_or(now.date),
                change.clock.unwrap_or(now.clock),
                change.zone.unwrap_or(now.zone),
            ],
        )?;
        Ok(())
    }

    /// Signs one of the account's devices out.
    ///
    /// # Errors
    ///
    /// The database. An unknown device is no error: it is signed out.
    pub fn remove_device(&mut self, who: &Signed, id: &str) -> Result<(), Error> {
        self.pairings.retain(|_, p| p.account != who.account);
        self.db.execute(
            "DELETE FROM devices WHERE account = ?1 AND id = ?2",
            params![who.account, id],
        )?;
        log::info(&format!("{} removed a device", who.name));
        Ok(())
    }

    /// Gives a device of the account another name, cut to its longest length.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::BadRequest`] for an empty name, or the database.
    pub fn rename_device(&mut self, who: &Signed, id: &str, name: &str) -> Result<(), Error> {
        let name = shown(name.trim(), DEVICE_NAME);
        if name.is_empty() {
            return Err(ErrorCode::BadRequest.into());
        }
        self.db.execute(
            "UPDATE devices SET name = ?3 WHERE account = ?1 AND id = ?2",
            params![who.account, id, name],
        )?;
        Ok(())
    }

    /// Deletes the account of `who` with everything in it. The devices keep what they have.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotAllowed`] for the last administrator while others have accounts, or the
    /// database.
    pub fn delete_own(&mut self, who: &Signed) -> Result<(), Error> {
        self.delete_account(who.account)
    }

    // The second factor.

    /// A new secret for an authenticator app; in force after [`Store::confirm_second_factor`].
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotAllowed`] while one is in force, or the database.
    pub fn new_second_factor(&self, who: &Signed) -> Result<SecondFactor, Error> {
        let secret = keys::random::<20>()?;
        let sealed = who
            .key
            .data()
            .seal(&format!("{}/second", who.account), &secret)?;
        let changed = self.db.execute(
            "UPDATE accounts SET second_factor = ?2, second_factor_step = 0 \
             WHERE id = ?1 AND second_factor_on = 0",
            params![who.account, sealed],
        )?;
        if changed == 0 {
            return Err(ErrorCode::NotAllowed.into());
        }
        let secret = second_factor::base32(&secret);
        Ok(SecondFactor {
            link: format!(
                "otpauth://totp/FennecPace:{}?secret={secret}&issuer=FennecPace",
                who.name
            ),
            secret,
        })
    }

    /// Switches the second factor on (with a right code of the new secret) or off (with one of
    /// the secret in force).
    ///
    /// # Errors
    ///
    /// [`ErrorCode::SecondFactor`]: wrong code; or the database.
    pub fn confirm_second_factor(
        &mut self,
        who: &Signed,
        code: &str,
        on: bool,
        now_ms: u64,
    ) -> Result<(), Error> {
        if !on && self.second_factor_required()? {
            return Err(ErrorCode::NotAllowed.into());
        }
        self.may_try(&who.name, now_ms)?;
        let (sealed, last): (Option<Vec<u8>>, i64) = self.db.query_row(
            "SELECT second_factor, second_factor_step FROM accounts WHERE id = ?1",
            [who.account],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let sealed = sealed.ok_or(ErrorCode::BadRequest)?;
        let secret = who
            .key
            .data()
            .open(&format!("{}/second", who.account), &sealed)?;
        let Some(step) = second_factor::check(&secret, code, now_ms, whole(last)) else {
            self.wrong(&who.name, now_ms);
            return Err(ErrorCode::SecondFactor.into());
        };
        self.right(&who.name);
        self.db.execute(
            "UPDATE accounts SET second_factor_on = ?2, second_factor_step = ?3, \
             second_factor = CASE WHEN ?2 THEN second_factor END WHERE id = ?1",
            params![who.account, on, integer(step)],
        )?;
        let to = if on { "on" } else { "off" };
        log::info(&format!("{} switched two-step sign-in {to}", who.name));
        Ok(())
    }

    // Records.

    /// What changed after revision `since`.
    ///
    /// # Errors
    ///
    /// The database, or a damaged record.
    pub fn changes(&self, who: &Signed, since: u64) -> Result<Changes, Error> {
        let mut query = self.db.prepare(
            "SELECT kind, id, rev, changed_ms, body FROM records \
             WHERE account = ?1 AND rev > ?2 ORDER BY rev",
        )?;
        let mut rows = query.query(params![who.account, integer(since)])?;
        let mut page = Changes {
            epoch: self.account_epoch(who)?,
            records: Vec::new(),
            until: since,
            more: false,
        };
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            if bytes >= PAGE_BYTES {
                page.more = true;
                break;
            }
            let key = Key {
                kind: row.get(0)?,
                id: row.get(1)?,
            };
            let body = row
                .get::<_, Option<Vec<u8>>>(4)?
                .map(|sealed| self.opened(who, &key, &sealed))
                .transpose()?;
            bytes += 200 + body.as_ref().map_or(0, String::len);
            page.until = whole(row.get(2)?);
            page.records.push(Record {
                key,
                rev: page.until,
                changed_ms: whole(row.get(3)?),
                body,
            });
        }
        Ok(page)
    }

    #[expect(clippy::unused_self, reason = "reads as part of the store")]
    fn opened(&self, who: &Signed, key: &Key, sealed: &[u8]) -> Result<String, Error> {
        unsqueezed(&who.key.data().open(&place(who.account, key), sealed)?)
    }

    /// Stores changes, each only if nobody wrote the record since the device last saw it.
    ///
    /// # Errors
    ///
    /// Refused as a whole: other data, a bad key, too big; or the database. Nothing is stored
    /// then.
    pub fn write(
        &mut self,
        who: &Signed,
        request: &WriteRequest,
        now_ms: u64,
    ) -> Result<WriteResponse, Error> {
        if request.epoch != self.account_epoch(who)? {
            return Err(ErrorCode::OtherEpoch.into());
        }
        for write in &request.writes {
            if !write.key.is_valid() {
                return Err(ErrorCode::BadRequest.into());
            }
            if write.body.as_ref().map_or(0, String::len) > MAX_RECORD_BYTES {
                return Err(ErrorCode::TooBig.into());
            }
        }
        let account = who.account;
        let tx = self.db.transaction()?;
        let mut rev: i64 =
            tx.query_row("SELECT rev FROM accounts WHERE id = ?1", [account], |row| {
                row.get(0)
            })?;
        let mut results = Vec::with_capacity(request.writes.len());
        for write in &request.writes {
            let (kind, id) = (&write.key.kind, &write.key.id);
            let (now, old): (i64, Option<Vec<u8>>) = tx
                .query_row(
                    "SELECT rev, body FROM records WHERE account = ?1 AND kind = ?2 AND id = ?3",
                    params![account, kind, id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .unwrap_or((0, None));
            if whole(now) != write.base_rev {
                results.push(Written::Conflict);
                continue;
            }
            let body = write
                .body
                .as_deref()
                .map(|text| {
                    who.key
                        .data()
                        .seal(&place(account, &write.key), &squeezed(text)?)
                })
                .transpose()?;
            if body.is_some() {
                tx.execute(
                    "DELETE FROM trash WHERE account = ?1 AND kind = ?2 AND id = ?3",
                    params![account, kind, id],
                )?;
            } else if let Some(old) = old {
                tx.execute(
                    "INSERT OR REPLACE INTO trash (account, kind, id, deleted_ms, body) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![account, kind, id, integer(now_ms), old],
                )?;
            }
            rev += 1;
            tx.execute(
                "INSERT OR REPLACE INTO records (account, kind, id, rev, changed_ms, body) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![account, kind, id, rev, integer(write.changed_ms), body],
            )?;
            results.push(Written::Stored(whole(rev)));
        }
        tx.execute(
            "UPDATE accounts SET rev = ?2 WHERE id = ?1",
            params![account, rev],
        )?;
        tx.commit()?;
        Ok(WriteResponse { results })
    }

    /// What the account deleted in the last [`TRASH_DAYS`] days, the latest first. A device
    /// brings one back by writing it again.
    ///
    /// # Errors
    ///
    /// The database, or a damaged record.
    pub fn trash(&self, who: &Signed) -> Result<Vec<Trashed>, Error> {
        let mut query = self.db.prepare(
            "SELECT kind, id, deleted_ms, body FROM trash WHERE account = ?1 \
             ORDER BY deleted_ms DESC, id",
        )?;
        let mut rows = query.query([who.account])?;
        let mut list = Vec::new();
        while let Some(row) = rows.next()? {
            let key = Key {
                kind: row.get(0)?,
                id: row.get(1)?,
            };
            let sealed: Vec<u8> = row.get(3)?;
            list.push(Trashed {
                body: self.opened(who, &key, &sealed)?,
                key,
                deleted_ms: whole(row.get(2)?),
            });
        }
        Ok(list)
    }

    /// Removes what was deleted more than [`TRASH_DAYS`] days ago for good.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn empty_old_trash(&self, now_ms: u64) -> Result<usize, Error> {
        let before = now_ms.saturating_sub(TRASH_DAYS * DAY_MS);
        Ok(self
            .db
            .execute("DELETE FROM trash WHERE deleted_ms < ?1", [integer(before)])?)
    }

    // For administrators. None of this opens an account's key.

    /// Every account, by name.
    ///
    /// # Errors
    ///
    /// The database.
    pub fn accounts(&self) -> Result<Vec<AccountRow>, Error> {
        let mut query = self.db.prepare(
            "SELECT a.id, a.name, a.admin, a.locked, a.second_factor_on, \
             (SELECT COUNT(*) FROM devices d WHERE d.account = a.id), \
             (SELECT MAX(seen_ms) FROM devices d WHERE d.account = a.id), \
             (SELECT COALESCE(SUM(LENGTH(body)), 0) FROM records r WHERE r.account = a.id) + \
             (SELECT COALESCE(SUM(LENGTH(body)), 0) FROM trash t WHERE t.account = a.id), \
             (SELECT jpeg FROM pictures p WHERE p.account = a.id) \
             FROM accounts a ORDER BY a.name",
        )?;
        let rows = query.query_map([], |row| {
            Ok(AccountRow {
                id: row.get(0)?,
                name: row.get(1)?,
                admin: row.get(2)?,
                locked: row.get(3)?,
                second_factor: row.get(4)?,
                devices: row.get(5)?,
                seen_ms: row.get::<_, Option<i64>>(6)?.map(whole),
                bytes: whole(row.get(7)?),
                picture: row.get::<_, Option<Vec<u8>>>(8)?.map(|jpeg| base64(&jpeg)),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether another account than this one can manage the server.
    fn has_other_admin(&self, account: i64) -> Result<bool, Error> {
        Ok(self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE admin = 1 AND locked = 0 AND id <> ?1)",
            [account],
            |row| row.get(0),
        )?)
    }

    /// Makes an account an administrator, or no longer one.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotAllowed`] if nobody would be left to manage the server, or the database.
    pub fn set_admin(&self, account: i64, admin: bool) -> Result<(), Error> {
        if !admin && !self.has_other_admin(account)? {
            return Err(ErrorCode::NotAllowed.into());
        }
        self.db.execute(
            "UPDATE accounts SET admin = ?2 WHERE id = ?1",
            params![account, admin],
        )?;
        let now = if admin { "now" } else { "no longer" };
        self.log_change(&format!("{} is {now} an admin", self.name_of(account)?));
        Ok(())
    }

    /// Locks an account, or opens it again. Its data stays.
    ///
    /// # Errors
    ///
    /// As [`Store::set_admin`].
    pub fn set_locked(&mut self, account: i64, locked: bool) -> Result<(), Error> {
        if locked && !self.has_other_admin(account)? {
            return Err(ErrorCode::NotAllowed.into());
        }
        self.pairings.retain(|_, p| p.account != account);
        self.db.execute(
            "UPDATE accounts SET locked = ?2 WHERE id = ?1",
            params![account, locked],
        )?;
        let done = if locked { "locked" } else { "unlocked" };
        self.log_change(&format!("Account {} {done}", self.name_of(account)?));
        Ok(())
    }

    /// Deletes an account with everything in it.
    ///
    /// # Errors
    ///
    /// [`ErrorCode::NotAllowed`] if others are left and nobody to manage the server, or the
    /// database.
    pub fn delete_account(&mut self, account: i64) -> Result<(), Error> {
        let others: bool = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id <> ?1)",
            [account],
            |row| row.get(0),
        )?;
        if others && !self.has_other_admin(account)? {
            return Err(ErrorCode::NotAllowed.into());
        }
        self.pairings.retain(|_, p| p.account != account);
        let name = self.name_of(account)?;
        self.db
            .execute("DELETE FROM accounts WHERE id = ?1", [account])?;
        self.log_change(&format!("Account {name} deleted"));
        Ok(())
    }
}

fn base64(bytes: &[u8]) -> String {
    BASE64_STANDARD.encode(bytes)
}

fn set_epoch(tx: &Transaction<'_>, epoch: &str) -> Result<(), Error> {
    tx.execute(
        "INSERT OR REPLACE INTO meta (name, value) VALUES ('epoch', ?1)",
        [epoch],
    )?;
    Ok(())
}

/// Longest name of a device, in characters.
const DEVICE_NAME: usize = 60;

/// Signs a device in; its token. One that was signed in already keeps its place and its name in
/// the list, and its earlier token ends.
fn add_device(
    tx: &Transaction<'_>,
    account: i64,
    key: &AccountKey,
    device: &DeviceInfo,
    now_ms: u64,
) -> Result<String, Error> {
    let token = format!("{}{}", guid()?, guid()?);
    let made = from_secret(&token);
    let install = device
        .install
        .as_ref()
        .filter(|install| !install.is_empty())
        .map(|install| from_secret(&format!("{account} {install}")).check);
    let mut place = None;
    if let Some(check) = install {
        place = tx
            .query_row(
                "SELECT d.id, d.name FROM installs i JOIN devices d ON d.id = i.device \
                 WHERE i.install_check = ?1",
                [check],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        if let Some((id, _)) = &place {
            tx.execute("DELETE FROM devices WHERE id = ?1", [id])?;
        }
        // Up to 0.5.1 every sign-in of a browser made an entry of its own.
        tx.execute(
            "DELETE FROM devices WHERE account = ?1 AND platform = ?2 AND ?3 = ?2 AND name = ?4 \
             AND id NOT IN (SELECT device FROM installs)",
            params![
                account,
                WEB,
                device.platform,
                shown(&device.name, DEVICE_NAME)
            ],
        )?;
    }
    let (id, name) = match place {
        Some(place) => place,
        None => (guid()?, shown(&device.name, DEVICE_NAME)),
    };
    tx.execute(
        "INSERT INTO devices (id, account, token_check, key_by_token, name, platform, seen_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id,
            account,
            made.check,
            key.locked(&made.lock, account)?,
            name,
            shown(&device.platform, 20),
            integer(now_ms)
        ],
    )?;
    if let Some(check) = install {
        tx.execute(
            "INSERT INTO installs (device, install_check) VALUES (?1, ?2)",
            params![id, check],
        )?;
    }
    Ok(token)
}

#[cfg(test)]
mod tests;
