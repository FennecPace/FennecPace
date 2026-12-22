//! File names of session logs and how many are kept.

use std::io;
use std::path::{Path, PathBuf};

use crate::time::utc_secs;

/// Start of every session log file name.
pub const FILE_PREFIX: &str = "fennecpace-log-";

/// End of every session log file name.
pub const FILE_SUFFIX: &str = ".jsonl";

/// `fennecpace-log-YYYYMMDD-HHMMSS.jsonl` for a Unix time in seconds, UTC. Names sort by
/// time up to the year 9999.
#[must_use]
pub fn file_name(unix_secs: u64) -> String {
    format!("{FILE_PREFIX}{}{FILE_SUFFIX}", utc_secs(unix_secs).compact)
}

/// What [`purge`] did.
#[derive(Debug, Default)]
pub struct Retention {
    /// Files deleted.
    pub deleted: Vec<PathBuf>,
    /// Files that could not be deleted, with the error. They stay for the next round.
    pub failed: Vec<(PathBuf, io::Error)>,
}

/// How many session logs stay on disk. A log goes when any one of the three says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most logs kept.
    pub keep: usize,
    /// Oldest log kept, in seconds between its start (from its name) and now. A name whose
    /// time cannot be read has no age and is not deleted for it.
    pub max_age_secs: u64,
    /// Most bytes all kept logs have together. Counted from the newest; the first log that
    /// would pass it goes, and every older one with it.
    pub max_total_bytes: u64,
}

impl Limits {
    /// Only a number of logs: no bound on age or size.
    #[must_use]
    pub const fn newest(keep: usize) -> Self {
        Self {
            keep,
            max_age_secs: u64::MAX,
            max_total_bytes: u64::MAX,
        }
    }
}

/// The start time in a session log's file name, Unix seconds UTC. `None` for another name or
/// a date that does not exist.
#[must_use]
pub fn started_at(name: &str) -> Option<u64> {
    let stamp = name.strip_prefix(FILE_PREFIX)?.strip_suffix(FILE_SUFFIX)?;
    let stamp = stamp.as_bytes();
    // `YYYYMMDD-HHMMSS`, then nothing or `-N` (a second log within the same second).
    if stamp.len() < 15 || stamp.get(8) != Some(&b'-') {
        return None;
    }
    if stamp.len() > 15 && stamp.get(15) != Some(&b'-') {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<u64> {
        let digits = stamp.get(from..to)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(digits).ok()?.parse().ok()
    };
    let (year, month, day) = (number(0, 4)?, number(4, 6)?, number(6, 8)?);
    let (hour, minute, second) = (number(9, 11)?, number(11, 13)?, number(13, 15)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    if year < 1970 {
        return None;
    }
    // Days since 1970-01-01 of a civil date (proleptic Gregorian), years counted from March.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let year_of_era = y - era * 400;
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = (era * 146_097 + day_of_era).checked_sub(719_468)?;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?;
    // A day that the month does not have (31 April) reads back as another date.
    (utc_secs(secs).compact.as_bytes().get(..15) == stamp.get(..15)).then_some(secs)
}

/// A session log on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    /// Its file name.
    pub name: String,
    /// Where it is.
    pub path: PathBuf,
    /// Its size in bytes; 0 if it cannot be read.
    pub size: u64,
}

/// The session logs in `dir` (files named `fennecpace-log-*.jsonl`), newest first: by name,
/// which carries the start time. A missing directory has none.
///
/// # Errors
///
/// Listing `dir` failed for another reason than its absence.
pub fn log_files(dir: &Path) -> io::Result<Vec<LogFile>> {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut logs: Vec<LogFile> = listing
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let is_log = name.starts_with(FILE_PREFIX)
                && name.ends_with(FILE_SUFFIX)
                && entry.file_type().is_ok_and(|t| t.is_file());
            is_log.then(|| LogFile {
                name,
                path: entry.path(),
                size: entry.metadata().map_or(0, |m| m.len()),
            })
        })
        .collect();
    logs.sort_unstable_by(|a, b| b.name.cmp(&a.name));
    Ok(logs)
}

/// Keeps the session logs in `dir` that `limits` allow and deletes the others. Newest means
/// the greatest file name (the names carry the start time). Only files named
/// `fennecpace-log-*.jsonl` are considered; `current` (compared by file name) is never deleted
/// and its size counts. `now_unix_secs` is the time ages are measured from; a log that starts
/// after it has age zero. A missing directory is nothing to do.
///
/// # Errors
///
/// Listing `dir` failed for another reason than its absence.
pub fn purge(
    dir: &Path,
    limits: Limits,
    now_unix_secs: u64,
    current: Option<&Path>,
) -> io::Result<Retention> {
    let mut outcome = Retention::default();
    let logs = log_files(dir)?;
    let current_name = current.and_then(Path::file_name);
    let mut total: u64 = 0;
    let mut over_total = false;
    for (index, LogFile { name, path, size }) in logs.into_iter().enumerate() {
        if Some(name.as_ref()) == current_name {
            total = total.saturating_add(size);
            continue;
        }
        let too_old = started_at(&name)
            .is_some_and(|started| now_unix_secs.saturating_sub(started) > limits.max_age_secs);
        over_total |= total.saturating_add(size) > limits.max_total_bytes;
        if index < limits.keep && !too_old && !over_total {
            total = total.saturating_add(size);
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => outcome.deleted.push(path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => outcome.failed.push((path, e)),
        }
    }
    Ok(outcome)
}
