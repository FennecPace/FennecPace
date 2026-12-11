//! [`RunLogReader`]: reads a session log, or a dev tool log, record by record.

use std::fmt;
use std::io::{self, BufRead};

use serde_json::Value;

use super::record::Record;
use super::{FORMAT, VERSION};

/// One record read back.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Its `t_ms`.
    pub t_ms: i64,
    /// The record.
    pub record: Record,
}

/// Why a line or the file could not be read.
#[derive(Debug)]
#[non_exhaustive]
pub enum ReadError {
    /// Reading the source failed. Reading stops.
    Io(io::Error),
    /// A line (1-based) that is not a JSON object. Reading goes on.
    Json {
        /// Line number.
        line: u64,
        /// The parser's message.
        error: String,
    },
    /// A JSON object without an integer `t_ms` or a string `type`. Reading goes on.
    Envelope {
        /// Line number.
        line: u64,
        /// What is missing.
        problem: &'static str,
    },
    /// A known record type whose fields do not fit. Reading goes on.
    Record {
        /// Line number.
        line: u64,
        /// The `type`.
        kind: String,
        /// The parser's message.
        error: String,
    },
    /// `log_start` names another format. Reading stops.
    Format {
        /// Line number.
        line: u64,
        /// The `format` found.
        found: String,
    },
    /// `log_start` has a version this reader does not know. Reading stops.
    NewerVersion {
        /// Line number.
        line: u64,
        /// The `version` found.
        found: u64,
        /// The highest this reader knows ([`VERSION`]).
        known: u32,
    },
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "reading the log failed: {e}"),
            Self::Json { line, error } => write!(f, "line {line}: not a JSON object: {error}"),
            Self::Envelope { line, problem } => write!(f, "line {line}: {problem}"),
            Self::Record { line, kind, error } => {
                write!(f, "line {line}: bad {kind} record: {error}")
            }
            Self::Format { line, found } => {
                write!(f, "line {line}: not a session log (format {found:?})")
            }
            Self::NewerVersion { line, found, known } => write!(
                f,
                "line {line}: log version {found} is newer than this reader (up to {known}); \
                 update the app to read it"
            ),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

/// Iterates over the records of a log.
///
/// - Types it does not know are skipped and counted ([`Self::skipped`]), unknown fields
///   ignored. A dev tool log (`fennecpace-dev`, no `log_start`) reads the same way: its types
///   are skipped except the ones it shares with this format (`refused`).
/// - A last line without a newline that does not parse is a cut-off write: reading ends
///   without an error and [`Self::truncated`] is set.
/// - A bad line in the middle yields an error and reading goes on. An I/O error, another
///   format or a newer version yields an error and ends reading.
/// - Blank lines are ignored.
#[derive(Debug)]
pub struct RunLogReader<R: BufRead> {
    source: R,
    line: u64,
    skipped: u64,
    truncated: bool,
    done: bool,
}

impl<R: BufRead> RunLogReader<R> {
    /// A reader over `source`.
    pub const fn new(source: R) -> Self {
        Self {
            source,
            line: 0,
            skipped: 0,
            truncated: false,
            done: false,
        }
    }

    /// Records of unknown types skipped so far.
    #[must_use]
    pub const fn skipped(&self) -> u64 {
        self.skipped
    }

    /// Whether the last line was cut off.
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.truncated
    }

    /// Lines read so far.
    #[must_use]
    pub const fn lines(&self) -> u64 {
        self.line
    }

    /// The next line's outcome: `None` at the end, `Some(None)` for a line that gives no
    /// record (blank or skipped).
    fn next_line(&mut self) -> Option<Option<Result<Entry, ReadError>>> {
        let mut buf = Vec::new();
        match self.source.read_until(b'\n', &mut buf) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(e) => {
                self.done = true;
                return Some(Some(Err(ReadError::Io(e))));
            }
        }
        self.line = self.line.saturating_add(1);
        let complete = buf.last() == Some(&b'\n');
        let line = self.line;
        let parsed = std::str::from_utf8(&buf)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                if text.trim().is_empty() {
                    Ok(None)
                } else {
                    serde_json::from_str::<Value>(text)
                        .map(Some)
                        .map_err(|e| e.to_string())
                }
            });
        let value = match parsed {
            Ok(None) => return Some(None),
            Ok(Some(value)) => value,
            Err(_) if !complete => {
                self.truncated = true;
                self.done = true;
                return None;
            }
            Err(error) => return Some(Some(Err(ReadError::Json { line, error }))),
        };
        let Value::Object(map) = value else {
            return Some(Some(Err(ReadError::Json {
                line,
                error: "not an object".to_owned(),
            })));
        };
        let Some(t_ms) = map.get("t_ms").and_then(Value::as_i64) else {
            return Some(Some(Err(ReadError::Envelope {
                line,
                problem: "no integer t_ms",
            })));
        };
        let Some(kind) = map.get("type").and_then(Value::as_str).map(str::to_owned) else {
            return Some(Some(Err(ReadError::Envelope {
                line,
                problem: "no string type",
            })));
        };
        if kind == "log_start" {
            let format = map.get("format").and_then(Value::as_str).unwrap_or("");
            if format != FORMAT {
                self.done = true;
                return Some(Some(Err(ReadError::Format {
                    line,
                    found: format.to_owned(),
                })));
            }
            if let Some(found) = map.get("version").and_then(Value::as_u64)
                && found > u64::from(VERSION)
            {
                self.done = true;
                return Some(Some(Err(ReadError::NewerVersion {
                    line,
                    found,
                    known: VERSION,
                })));
            }
        }
        if !Record::TYPES.contains(&kind.as_str()) {
            self.skipped = self.skipped.saturating_add(1);
            return Some(None);
        }
        Some(Some(
            serde_json::from_value::<Record>(Value::Object(map))
                .map(|record| Entry { t_ms, record })
                .map_err(|e| ReadError::Record {
                    line,
                    kind,
                    error: e.to_string(),
                }),
        ))
    }
}

impl<R: BufRead> Iterator for RunLogReader<R> {
    type Item = Result<Entry, ReadError>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            match self.next_line() {
                None => {
                    self.done = true;
                }
                Some(None) => {}
                Some(Some(item)) => return Some(item),
            }
        }
        None
    }
}

impl<R: BufRead> std::iter::FusedIterator for RunLogReader<R> {}
