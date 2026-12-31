//! What happened on the server: sign-ins, changes of accounts, backups, errors. Printed for
//! `docker logs`, one JSON object a line (`time`, `level`, `msg`), which log viewers read; and
//! kept for the web page, also over a restart.
//!
//! Never in it: what an account holds, passwords, codes, and names typed at a sign-in that no
//! account has (people type passwords there).

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::api::now_ms;
use crate::backup::date;

/// The file, in the data folder: one entry a line, as JSON.
pub const FILE: &str = "server.log";

/// How many entries are kept.
const KEPT: usize = 2000;

/// Longest text of an entry, in characters.
const TEXT: usize = 500;

/// How bad it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    /// All is well.
    Info,
    /// Worth a look.
    Warn,
    /// Something failed.
    Error,
}

/// One thing that happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// When, Unix milliseconds; the last time, if it happened several times in a row.
    pub at_ms: u64,
    /// How bad it is.
    pub level: Level,
    /// What.
    pub text: String,
    /// How often in a row.
    #[serde(default = "once")]
    pub times: u32,
}

/// Set while the server runs; a command typed by hand prints plain text.
static JSON: AtomicBool = AtomicBool::new(false);

/// A line of the output.
#[derive(Serialize)]
struct Line<'a> {
    time: String,
    level: Level,
    msg: &'a str,
    /// The code that makes the first account, the server's certificate and the link of both.
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    certificate: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<&'a str>,
}

/// A time as in RFC 3339, in UTC.
fn timestamp(ms: u64) -> String {
    let (y, m, d, secs) = date(ms);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        ms % 1000
    )
}

fn print(line: &Line<'_>) {
    if let Ok(text) = serde_json::to_string(line) {
        println!("{text}");
    }
}

/// From now on the output is JSON.
pub fn as_json() {
    JSON.store(true, Ordering::Relaxed);
}

/// What makes the first account. Printed only: the log on the web page has no codes.
pub fn first_start(code: &str, certificate: Option<&str>, link: Option<&str>) {
    print(&Line {
        time: timestamp(now_ms()),
        level: Level::Info,
        msg: "No account yet. The first one manages this server: make it on the web page with this code",
        code: Some(code),
        certificate,
        link,
    });
}

const fn once() -> u32 {
    1
}

/// The entries and their file.
#[derive(Debug, Default)]
struct Log {
    entries: VecDeque<Entry>,
    file: Option<PathBuf>,
    /// Lines in the file: it is written anew when there are twice as many as are kept.
    lines: usize,
}

static LOG: Mutex<Log> = Mutex::new(Log {
    entries: VecDeque::new(),
    file: None,
    lines: 0,
});

impl Log {
    /// Adds an entry; the same again only counts.
    fn push(&mut self, entry: Entry) {
        if let Some(last) = self.entries.back_mut()
            && last.level == entry.level
            && last.text == entry.text
        {
            last.at_ms = entry.at_ms;
            last.times = last.times.saturating_add(entry.times);
            return;
        }
        if self.entries.len() >= KEPT {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// Takes over what the file holds, before what is here already, and writes to it from now on.
    fn open(&mut self, path: &Path) -> std::io::Result<()> {
        let text = match std::fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error),
        };
        let here = std::mem::take(&mut self.entries);
        // A line cut off by a crash is left out.
        let there = text.lines().filter_map(|l| serde_json::from_str(l).ok());
        for entry in there.chain(here) {
            self.push(entry);
        }
        self.file = Some(path.to_owned());
        self.rewrite()
    }

    fn rewrite(&mut self) -> std::io::Result<()> {
        let Some(path) = &self.file else {
            return Ok(());
        };
        let mut text = String::new();
        for entry in &self.entries {
            text.push_str(&serde_json::to_string(entry)?);
            text.push('\n');
        }
        let new = path.with_extension("log.new");
        std::fs::write(&new, text)?;
        std::fs::rename(&new, path)?;
        self.lines = self.entries.len();
        Ok(())
    }

    fn add(&mut self, entry: Entry) -> std::io::Result<()> {
        let line = serde_json::to_string(&entry)?;
        self.push(entry);
        let Some(path) = &self.file else {
            return Ok(());
        };
        if self.lines >= 2 * KEPT {
            return self.rewrite();
        }
        self.lines += 1;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(file, "{line}")
    }
}

/// Keeps the log in this data folder.
///
/// # Errors
///
/// The file cannot be read or written.
pub fn keep_in(data: &Path) -> std::io::Result<()> {
    LOG.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .open(&data.join(FILE))
}

/// All entries, the oldest first.
#[must_use]
pub fn entries() -> Vec<Entry> {
    let log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    log.entries.iter().cloned().collect()
}

fn show(at_ms: u64, level: Level, msg: &str) {
    if JSON.load(Ordering::Relaxed) {
        print(&Line {
            time: timestamp(at_ms),
            level,
            msg,
            code: None,
            certificate: None,
            link: None,
        });
    } else if level == Level::Info {
        println!("{msg}");
    } else {
        eprintln!("{msg}");
    }
}

fn add(level: Level, text: &str) {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(TEXT)
        .collect();
    let at_ms = now_ms();
    show(at_ms, level, &text);
    let entry = Entry {
        at_ms,
        level,
        text,
        times: 1,
    };
    let kept = LOG
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .add(entry);
    // Only printed: a full disk must not stop the server.
    if let Err(error) = kept {
        show(
            at_ms,
            Level::Error,
            &format!("The log cannot be written: {error}"),
        );
    }
}

/// Something happened as it should.
pub fn info(text: &str) {
    add(Level::Info, text);
}

/// Something is worth a look.
pub fn warning(text: &str) {
    add(Level::Warn, text);
}

/// Something failed.
pub fn error(text: &str) {
    add(Level::Error, text);
}

#[cfg(test)]
mod tests {
    #![expect(clippy::expect_used, reason = "test code")]
    use super::*;

    fn entry(at_ms: u64, text: &str) -> Entry {
        Entry {
            at_ms,
            level: Level::Info,
            text: text.to_owned(),
            times: 1,
        }
    }

    #[test]
    fn a_line_is_json_a_log_viewer_reads() {
        let line = Line {
            time: timestamp(1_798_713_525_007),
            level: Level::Warn,
            msg: "a \"b\"",
            code: None,
            certificate: None,
            link: None,
        };
        assert_eq!(
            serde_json::to_string(&line).expect("json"),
            r#"{"time":"2026-12-31T10:38:45.007Z","level":"warn","msg":"a \"b\""}"#
        );
    }

    #[test]
    fn the_same_in_a_row_counts_and_the_oldest_go() {
        let mut log = Log::default();
        for at in 1..=3 {
            log.push(entry(at, "a"));
        }
        assert_eq!((log.entries[0].times, log.entries[0].at_ms), (3, 3));
        for at in 0..KEPT as u64 {
            log.push(entry(at, &at.to_string()));
        }
        assert_eq!(log.entries.len(), KEPT);
        assert_eq!(log.entries[0].text, "0");
    }

    #[test]
    fn the_file_outlives_a_restart_and_stays_small() {
        let folder = std::env::temp_dir().join(format!("fennecpace-log-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("folder");
        let path = folder.join(FILE);
        let mut log = Log::default();
        log.push(entry(1, "before the folder was known"));
        log.open(&path).expect("no file yet");
        log.add(entry(2, "second")).expect("written");
        // A crash in the middle of a line.
        let whole = std::fs::read_to_string(&path).expect("file");
        std::fs::write(&path, format!("{whole}{{\"at_ms\":3,\"le")).expect("written");
        let mut again = Log::default();
        again.open(&path).expect("read");
        assert_eq!(again.entries, log.entries);
        for at in 0..3 * KEPT as u64 {
            again.add(entry(at, &at.to_string())).expect("written");
        }
        let lines = std::fs::read_to_string(&path)
            .expect("file")
            .lines()
            .count();
        assert!(lines <= 2 * KEPT, "{lines}");
        std::fs::remove_dir_all(&folder).expect("removed");
    }
}
