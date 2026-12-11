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

/// What [`retain_newest`] did.
#[derive(Debug, Default)]
pub struct Retention {
    /// Files deleted.
    pub deleted: Vec<PathBuf>,
    /// Files that could not be deleted, with the error. They stay for the next round.
    pub failed: Vec<(PathBuf, io::Error)>,
}

/// Keeps the `keep` newest session logs in `dir` and deletes older ones. Newest means the
/// greatest file name (the names carry the start time). Only files named
/// `fennecpace-log-*.jsonl` are considered; `current` (compared by file name) is never deleted
/// and counts as one of the kept files when it is among the newest. A missing directory is
/// nothing to do.
///
/// # Errors
///
/// Listing `dir` failed for another reason than its absence.
pub fn retain_newest(dir: &Path, keep: usize, current: Option<&Path>) -> io::Result<Retention> {
    let mut outcome = Retention::default();
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(outcome),
        Err(e) => return Err(e),
    };
    let current_name = current.and_then(Path::file_name);
    let mut names: Vec<std::ffi::OsString> = Vec::new();
    for entry in listing {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let is_log = name
            .to_str()
            .is_some_and(|n| n.starts_with(FILE_PREFIX) && n.ends_with(FILE_SUFFIX));
        if is_log && entry.file_type().is_ok_and(|t| t.is_file()) {
            names.push(name);
        }
    }
    names.sort_unstable_by(|a, b| b.cmp(a));
    for name in names.iter().skip(keep) {
        if Some(name.as_os_str()) == current_name {
            continue;
        }
        let path = dir.join(name);
        match std::fs::remove_file(&path) {
            Ok(()) => outcome.deleted.push(path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => outcome.failed.push((path, e)),
        }
    }
    Ok(outcome)
}
