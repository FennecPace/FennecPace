//! The writer thread of the session log: owns the file and does every bit of file work.
//!
//! One thread per log file. It opens `<dir>/fennecpace-log-YYYYMMDD-HHMMSS.jsonl`, removes
//! older logs beyond [`KEEP`] (never the one it writes), and then writes what the tap sends
//! until the tap ends the log or lets go of the channel.
//!
//! - Size: [`RunLogWriter`] keeps the file within its bound; once reached, the rest is
//!   dropped and counted, and the tap is told ("Log full").
//! - Flushing: about once a second while records come, at once after a record that says the
//!   link went, a stop or the end of a run, and when asked ([`Msg::Flush`]).
//! - Errors: the first failure (directory, file, write, flush) ends the thread and the tap is
//!   told ("Log stopped"). Nothing is retried and nothing is reported anywhere else.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, sync_channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fennecpace_scan::runlog::{
    DEFAULT_BOUND, DEFAULT_RESERVE, FILE_PREFIX, FILE_SUFFIX, Limits, LinkEvent, Record, RunEvent,
    RunLogWriter, file_name, purge,
};

use super::{CHANNEL_CAPACITY, Msg, Shared, Sink};

/// Folder of the session logs, next to the settings file.
pub const DIR_NAME: &str = "logs";

/// Session logs kept in the directory, the current one included.
pub const KEEP: usize = 10;

/// Longest time written records stay unflushed.
pub const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// Oldest session log kept: 30 days.
pub const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// Most bytes all session logs on disk have together (64 MiB): four logs at their size bound.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// What stays on disk: at most `keep` logs, none older than [`MAX_AGE`], together at most
/// [`MAX_TOTAL_BYTES`].
#[must_use]
pub const fn limits(keep: usize) -> Limits {
    Limits {
        keep,
        max_age_secs: MAX_AGE.as_secs(),
        max_total_bytes: MAX_TOTAL_BYTES,
    }
}

/// Deletes the session logs in `dir` that are past the limits. Run at every start of the app,
/// whether it records or not: logs of an earlier recording must not stay for ever once the
/// switch is off. On a thread of its own, since it touches files; nothing waits for it.
pub fn purge_at_start(dir: PathBuf) {
    // A thread that cannot be started costs disk space until the next start, nothing else.
    let _ = std::thread::Builder::new()
        .name("fennecpace-log-purge".to_owned())
        .spawn(move || {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let _ = purge(&dir, limits(KEEP), now, None);
        });
}

/// Where and how a log file is written.
#[derive(Debug, Clone)]
pub struct Config {
    /// The directory of the session logs; created if missing.
    pub dir: PathBuf,
    /// Size bound of the file, bytes.
    pub bound: u64,
    /// Part of the bound kept for the last records.
    pub reserve: u64,
    /// Logs kept in `dir`.
    pub keep: usize,
    /// Records the channel holds.
    pub capacity: usize,
}

impl Config {
    /// The defaults: 16 MiB per file, [`KEEP`] files, [`CHANNEL_CAPACITY`] records.
    #[must_use]
    pub const fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            bound: DEFAULT_BOUND,
            reserve: DEFAULT_RESERVE,
            keep: KEEP,
            capacity: CHANNEL_CAPACITY,
        }
    }
}

/// Starts a writer thread for a new log file. `None` if the thread could not be started. A
/// file that cannot be opened shows as a stopped log, not here: opening is the thread's work.
#[must_use]
pub fn spawn(config: Config) -> Option<Sink> {
    let (records, incoming) = sync_channel(config.capacity);
    let shared = Arc::new(Shared::default());
    let (finished, done) = std::sync::mpsc::channel::<()>();
    let theirs = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("fennecpace-log".to_owned())
        .spawn(move || {
            run(&config, &incoming, &theirs);
            // Dropping it tells whoever waits that the file is finished.
            drop(finished);
        })
        .ok()?;
    Some(Sink {
        records,
        shared,
        done: Some(done),
    })
}

fn run(config: &Config, incoming: &Receiver<Msg>, shared: &Shared) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let Ok((file, path)) = open(&config.dir, secs) else {
        shared.set_stopped();
        return;
    };
    // Older logs go; a failure here costs disk space, not this log.
    let _ = purge(&config.dir, limits(config.keep), secs, Some(&path));
    let log = RunLogWriter::with_bound(BufWriter::new(file), config.bound, config.reserve);
    pump(incoming, log, shared);
}

/// Creates the log file for a session that starts at `unix_secs`. Never opens an existing
/// file: a second log within the same second gets `-2`, `-3` and so on before the suffix.
///
/// # Errors
///
/// The directory could not be created or no file could be created in it.
pub fn open(dir: &Path, unix_secs: u64) -> std::io::Result<(File, PathBuf)> {
    std::fs::create_dir_all(dir)?;
    let plain = file_name(unix_secs);
    let stem = plain
        .strip_suffix(FILE_SUFFIX)
        .unwrap_or(plain.as_str())
        .to_owned();
    debug_assert!(stem.starts_with(FILE_PREFIX));
    for copy in 1..=99_u32 {
        let name = if copy == 1 {
            plain.clone()
        } else {
            format!("{stem}-{copy}{FILE_SUFFIX}")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many session logs of the same second",
    ))
}

/// Writes what comes in to `log` until the log is ended, the channel closes or writing fails.
pub fn pump<W: Write>(incoming: &Receiver<Msg>, mut log: RunLogWriter<W>, shared: &Shared) {
    let mut last_t = 0;
    let mut dirty_since: Option<Instant> = None;
    loop {
        let wait = dirty_since.map_or(Duration::from_secs(3600), |since| {
            FLUSH_EVERY.saturating_sub(since.elapsed())
        });
        match incoming.recv_timeout(wait) {
            Ok(Msg::Record { t_ms, record }) => {
                last_t = t_ms;
                let urgent = urgent(&record);
                let _ = log.write(t_ms, &record);
                if log.limited() {
                    shared.set_full();
                }
                if urgent {
                    log.flush();
                    dirty_since = None;
                } else if dirty_since.is_none() {
                    dirty_since = Some(Instant::now());
                }
            }
            Ok(Msg::Flush(answer)) => {
                log.flush();
                dirty_since = None;
                answer_flush(&answer);
            }
            Ok(Msg::End { t_ms, reason }) => {
                let _ = log.finish(t_ms, reason);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                log.flush();
                dirty_since = None;
            }
            Err(RecvTimeoutError::Disconnected) => {
                // The tap let go without saying why (its last message did not fit).
                let _ = log.finish(last_t, "closed");
                break;
            }
        }
        if log.failed() {
            break;
        }
    }
    if log.failed() {
        shared.set_stopped();
    }
}

fn answer_flush(answer: &Sender<()>) {
    // Nobody waiting any more is fine.
    let _ = answer.send(());
}

/// Records after which the file is flushed at once: what a tester needs on disk if the app
/// is killed right after.
const fn urgent(record: &Record) -> bool {
    match record {
        Record::LogStart(_) | Record::Stop(_) => true,
        Record::Link(link) => matches!(link.event, LinkEvent::Lost | LinkEvent::Down),
        Record::Run(run) => matches!(run.event, RunEvent::End),
        _ => false,
    }
}
