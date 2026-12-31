//! Backups of the whole server: one encrypted file each.
//!
//! A backup holds the database and the server's certificate, so that a new machine takes over
//! as the same server and no device has to be added again. The accounts' data in it is locked
//! as in the database itself ([`crate::keys`]): the file is encrypted once more with the
//! administrator's *backup passphrase*, which protects names, times and what recognises a
//! sign-in, and still opens nobody's data.
//!
//! # Format
//!
//! `FPBACKUP1`, a line feed, 16 bytes of salt, then the sealed content in parts: each part is
//! its length (4 bytes, high byte first) and that many sealed bytes. A part's place is its
//! number and whether it is the last, so parts cannot be swapped, left out or cut off. The
//! content is a list of files: name length (2 bytes), name, length (8 bytes), bytes.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::keys::{self, Lock, from_password};
use crate::store::Store;
use crate::tls;

const MAGIC: &[u8] = b"FPBACKUP1\n";
/// Content bytes in one part.
const PART: usize = 1024 * 1024;
/// The file name of the database, in the data folder and in a backup.
pub const DATABASE: &str = "fennecpace.db";
/// What every backup's file name starts and ends with; between them the time in UTC.
const PREFIX: &str = "fennecpace-server-";
const SUFFIX: &str = ".fpbackup";

/// Shortest backup passphrase, in characters.
pub const PASSPHRASE_CHARS: usize = 12;

struct Sealer<W: Write> {
    to: W,
    lock: Lock,
    part: Vec<u8>,
    number: u64,
}

fn part_place(number: u64, last: bool) -> String {
    format!("backup/{number}/{last}")
}

impl<W: Write> Sealer<W> {
    fn flush_part(&mut self, last: bool) -> Result<(), Error> {
        let sealed = self.lock.seal(&part_place(self.number, last), &self.part)?;
        let length = u32::try_from(sealed.len()).map_err(|_| Error::Crypto)?;
        self.to.write_all(&length.to_be_bytes())?;
        self.to.write_all(&sealed)?;
        self.part.clear();
        self.number += 1;
        Ok(())
    }

    fn add(&mut self, mut bytes: &[u8]) -> Result<(), Error> {
        while !bytes.is_empty() {
            if self.part.len() == PART {
                self.flush_part(false)?;
            }
            let (now, rest) = bytes.split_at(bytes.len().min(PART - self.part.len()));
            self.part.extend_from_slice(now);
            bytes = rest;
        }
        Ok(())
    }

    fn add_file(&mut self, name: &str, path: &Path) -> Result<(), Error> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        let name_length = u16::try_from(name.len()).map_err(|_| Error::Crypto)?;
        self.add(&name_length.to_be_bytes())?;
        self.add(name.as_bytes())?;
        self.add(&length.to_be_bytes())?;
        let mut buffer = vec![0; 64 * 1024];
        let mut copied = 0;
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            copied += read as u64;
            self.add(&buffer[..read])?;
        }
        if copied == length {
            Ok(())
        } else {
            Err(io::Error::other("a file changed while it was backed up").into())
        }
    }
}

struct Opener<R: Read> {
    from: R,
    lock: Lock,
    part: Vec<u8>,
    at: usize,
    number: u64,
    last: bool,
}

impl<R: Read> Opener<R> {
    fn next_part(&mut self) -> Result<(), Error> {
        let mut length = [0; 4];
        self.from.read_exact(&mut length)?;
        let length = u32::from_be_bytes(length) as usize;
        if length > PART + 64 {
            return Err(Error::Crypto);
        }
        let mut sealed = vec![0; length];
        self.from.read_exact(&mut sealed)?;
        for last in [false, true] {
            if let Ok(part) = self.lock.open(&part_place(self.number, last), &sealed) {
                (self.part, self.at, self.last) = (part, 0, last);
                self.number += 1;
                return Ok(());
            }
        }
        Err(Error::Crypto)
    }

    /// Fills `to`, or says that the content ended before its first byte.
    fn fill(&mut self, to: &mut [u8]) -> Result<bool, Error> {
        let mut done = 0;
        while done < to.len() {
            if self.at == self.part.len() {
                if self.last {
                    return if done == 0 {
                        Ok(false)
                    } else {
                        Err(Error::Crypto)
                    };
                }
                self.next_part()?;
                continue;
            }
            let now = (to.len() - done).min(self.part.len() - self.at);
            to[done..done + now].copy_from_slice(&self.part[self.at..self.at + now]);
            done += now;
            self.at += now;
        }
        Ok(true)
    }

    fn exactly(&mut self, to: &mut [u8]) -> Result<(), Error> {
        if self.fill(to)? {
            Ok(())
        } else {
            Err(Error::Crypto)
        }
    }
}

/// Writes a backup of `store` and the files in `data` to `target`, and reads it back whole
/// before it counts: a backup nobody can open is none. `scratch` is a folder on the server's own
/// disk for the copy of the database.
///
/// # Errors
///
/// Anything that failed; nothing is then left under `target`.
pub fn write(store: &Store, data: &Path, passphrase: &str, target: &Path) -> Result<(), Error> {
    let copy = data.join("backup-copy.tmp");
    let unfinished = target.with_extension("unfinished");
    let result = (|| {
        remove_if_there(&copy)?;
        store.copy_to(&copy)?;
        let salt = keys::random::<16>()?;
        let mut file = BufWriter::new(File::create(&unfinished)?);
        file.write_all(MAGIC)?;
        file.write_all(&salt)?;
        let mut sealer = Sealer {
            to: file,
            lock: from_password(passphrase, &salt)?.lock,
            part: Vec::with_capacity(PART),
            number: 0,
        };
        sealer.add_file(DATABASE, &copy)?;
        for name in tls::FILES {
            let path = data.join(name);
            if path.exists() {
                sealer.add_file(name, &path)?;
            }
        }
        sealer.flush_part(true)?;
        let file = sealer
            .to
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?;
        file.sync_all()?;
        drop(file);
        check(&unfinished, passphrase)?;
        fs::rename(&unfinished, target)?;
        Ok(())
    })();
    let _ = remove_if_there(&copy);
    if result.is_err() {
        let _ = remove_if_there(&unfinished);
    }
    result
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Reads the whole backup at `path` and hands each of its files to `take`.
fn read(
    path: &Path,
    passphrase: &str,
    mut take: impl FnMut(&str) -> Result<Box<dyn Write>, Error>,
) -> Result<(), Error> {
    let mut file = BufReader::new(File::open(path)?);
    let mut magic = [0; MAGIC.len()];
    file.read_exact(&mut magic)?;
    if magic != MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a FennecPace backup").into());
    }
    let mut salt = [0; 16];
    file.read_exact(&mut salt)?;
    let mut opener = Opener {
        from: file,
        lock: from_password(passphrase, &salt)?.lock,
        part: Vec::new(),
        at: 0,
        number: 0,
        last: false,
    };
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let mut length = [0; 2];
        if !opener.fill(&mut length)? {
            return Ok(());
        }
        let mut name = vec![0; usize::from(u16::from_be_bytes(length))];
        opener.exactly(&mut name)?;
        let name = String::from_utf8(name).map_err(|_| Error::Crypto)?;
        let mut length = [0; 8];
        opener.exactly(&mut length)?;
        let mut left = u64::from_be_bytes(length);
        let mut to = take(&name)?;
        while left > 0 {
            let now = usize::try_from(left).map_or(buffer.len(), |l| l.min(buffer.len()));
            opener.exactly(&mut buffer[..now])?;
            to.write_all(&buffer[..now])?;
            left -= now as u64;
        }
        to.flush()?;
    }
}

/// Whether the backup at `path` is whole and opens with `passphrase`.
///
/// # Errors
///
/// It is not, or cannot be read.
pub fn check(path: &Path, passphrase: &str) -> Result<(), Error> {
    let mut database = false;
    read(path, passphrase, |name| {
        database |= name == DATABASE;
        Ok(Box::new(io::sink()))
    })?;
    if database { Ok(()) } else { Err(Error::Crypto) }
}

/// Puts the backup at `path` in place in the folder `data`. What was there is kept beside it as
/// `<name>.before-restore`. The server must not be running on the folder.
///
/// # Errors
///
/// The backup does not open, or a file cannot be written. Nothing is replaced before the whole
/// backup was read and its database opened.
pub fn restore(path: &Path, passphrase: &str, data: &Path) -> Result<(), Error> {
    fs::create_dir_all(data)?;
    let mut names: Vec<&'static str> = Vec::new();
    read(path, passphrase, |name| {
        // Only the files a backup has; a name is never used as a path.
        let known = [DATABASE]
            .into_iter()
            .chain(tls::FILES)
            .find(|known| *known == name)
            .ok_or(Error::Crypto)?;
        names.push(known);
        Ok(Box::new(tls::create_private(&incoming(data, known))?))
    })?;
    let new = incoming(data, DATABASE);
    let mut store = Store::open(&new)?;
    store.was_restored()?;
    store.close()?;
    for name in names {
        let place = data.join(name);
        if place.exists() {
            fs::rename(&place, data.join(format!("{name}.before-restore")))?;
        }
        // Left by a server that was cut off: they belong to the old database.
        if name == DATABASE {
            for rest in ["-wal", "-shm"] {
                remove_if_there(&data.join(format!("{name}{rest}")))?;
            }
        }
        if let Err(error) = fs::rename(incoming(data, name), &place) {
            // Rather the old data than none.
            let _ = fs::rename(data.join(format!("{name}.before-restore")), &place);
            return Err(error.into());
        }
    }
    Ok(())
}

fn incoming(data: &Path, name: &str) -> PathBuf {
    data.join(format!("{name}.incoming"))
}

/// The file name of a backup made at this time.
#[must_use]
pub fn file_name(now_ms: u64) -> String {
    let (y, m, d, secs) = date(now_ms);
    format!(
        "{PREFIX}{y:04}{m:02}{d:02}-{:02}{:02}{:02}{SUFFIX}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// Year, month, day and second of the day in UTC (Howard Hinnant's `civil_from_days`).
pub(crate) const fn date(now_ms: u64) -> (u64, u64, u64, u64) {
    let secs = now_ms / 1000;
    let z = secs / 86_400 + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day, secs % 86_400)
}

/// How many backups stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keep {
    /// The last one of each of this many days.
    pub days: usize,
    /// The last one of each of this many weeks.
    pub weeks: usize,
    /// The last one of each of this many months.
    pub months: usize,
}

impl Default for Keep {
    fn default() -> Self {
        Self {
            days: 7,
            weeks: 4,
            months: 12,
        }
    }
}

/// A backup file by its name: `YYYYMMDD-HHMMSS`; `None` for any other file.
fn stamp(name: &str) -> Option<&str> {
    let stamp = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let plain = |(i, b): (usize, u8)| {
        if i == 8 {
            b == b'-'
        } else {
            b.is_ascii_digit()
        }
    };
    (stamp.len() == 15 && stamp.bytes().enumerate().all(plain)).then_some(stamp)
}

/// Which of these backup files are no longer needed. The newest always stays, and so does every
/// file that is not named like a backup.
#[must_use]
pub fn superseded(names: &[String], keep: Keep) -> Vec<String> {
    let mut stamps: Vec<(&str, &String)> = names
        .iter()
        .filter_map(|name| Some((stamp(name)?, name)))
        .collect();
    stamps.sort_unstable_by(|a, b| b.cmp(a));
    let mut kept: Vec<&String> = stamps.first().map(|(_, name)| *name).into_iter().collect();
    let week = |stamp: &str| {
        let part = |range: std::ops::Range<usize>| stamp[range].parse::<u64>().unwrap_or(0);
        // Days since a Monday, by the inverse of `date`.
        let (y, m, d) = (part(0..4), part(4..6), part(6..8));
        let y = if m <= 2 { y.saturating_sub(1) } else { y };
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d;
        let days = y * 365 + y / 4 - y / 100 + y / 400 + doy;
        // 1 March of the year 0 was a Wednesday, and `doy` counts from 1.
        ((days + 1) / 7).to_string()
    };
    let mut keep_last = |count: usize, period: &dyn Fn(&str) -> String| {
        let mut seen: Vec<String> = Vec::new();
        for (stamp, name) in &stamps {
            let period = period(stamp);
            if seen.contains(&period) {
                continue;
            }
            if seen.len() == count {
                break;
            }
            seen.push(period);
            kept.push(name);
        }
    };
    keep_last(keep.days, &|stamp| stamp[..8].to_owned());
    keep_last(keep.weeks, &week);
    keep_last(keep.months, &|stamp| stamp[..6].to_owned());
    stamps
        .iter()
        .filter(|(_, name)| !kept.contains(name))
        .map(|(_, name)| (*name).clone())
        .collect()
}

/// Whether a file name is one of a backup, and so safe to be put after a folder.
#[must_use]
pub fn is_backup(name: &str) -> bool {
    stamp(name).is_some()
}

/// The backups in a folder, newest first, with their sizes.
///
/// # Errors
///
/// The folder cannot be read.
pub fn list(folder: &Path) -> io::Result<Vec<(String, u64)>> {
    let mut list = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string()
            && stamp(&name).is_some()
        {
            list.push((name, entry.metadata()?.len()));
        }
    }
    list.sort_unstable_by(|a, b| b.cmp(a));
    Ok(list)
}

/// A copy of an open database, consistent although it is in use.
pub(crate) fn copy_database(from: &Connection, to: &Path) -> Result<(), Error> {
    let mut target = Connection::open(to)?;
    rusqlite::backup::Backup::new(from, &mut target)?.run_to_completion(
        1000,
        std::time::Duration::ZERO,
        None,
    )?;
    target.pragma_update(None, "journal_mode", "DELETE")?;
    target.close().map_err(|(_, e)| e)?;
    Ok(())
}

#[cfg(test)]
mod tests;
