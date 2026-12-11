//! [`RunLogWriter`]: writes records to any [`Write`], within a byte bound, never panicking.

use std::io::{self, Write};

use serde_json::Value;

use super::envelope;
use super::record::{Limit, LogEnd, Record};

/// Default size bound of one log, bytes (16 MiB).
pub const DEFAULT_BOUND: u64 = 16 * 1024 * 1024;

/// Default part of the bound kept for the `limit` and `log_end` records (64 KiB).
pub const DEFAULT_RESERVE: u64 = 64 * 1024;

/// What became of one record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WriteOutcome {
    /// Written in full.
    Written,
    /// Not written: the bound was reached, the log was finished, or the record was one the
    /// writer writes itself (`limit`, `log_end`). Counted in [`RunLogWriter::dropped`].
    Dropped,
    /// Not written: an earlier I/O error made the writer inert. Not counted.
    Inert,
}

/// Writes records as JSON Lines to `W`.
///
/// - Bound: normal records are written while the file stays within `bound - reserve` bytes.
///   The first record that would pass that writes one `limit` record instead; from then on
///   everything is dropped and counted, except the final `log_end` from [`Self::finish`]. The
///   file never grows past `bound`.
/// - Errors: the first I/O error makes the writer inert ([`Self::failed`]); later calls do
///   nothing. Nothing here panics.
/// - Flushing: only [`Self::flush`] and [`Self::finish`] flush `W`; the owner decides when.
///
/// No threads, no clock: the owner passes `t_ms`.
#[derive(Debug)]
pub struct RunLogWriter<W: Write> {
    out: W,
    bound: u64,
    reserve: u64,
    bytes: u64,
    records: u64,
    dropped: u64,
    limited: bool,
    ended: bool,
    error: Option<io::ErrorKind>,
}

impl<W: Write> RunLogWriter<W> {
    /// A writer with [`DEFAULT_BOUND`] and [`DEFAULT_RESERVE`].
    #[must_use]
    pub fn new(out: W) -> Self {
        Self::with_bound(out, DEFAULT_BOUND, DEFAULT_RESERVE)
    }

    /// A writer with its own bound and reserve, bytes. A reserve larger than the bound is cut
    /// to the bound.
    #[must_use]
    pub fn with_bound(out: W, bound: u64, reserve: u64) -> Self {
        Self {
            out,
            bound,
            reserve: reserve.min(bound),
            bytes: 0,
            records: 0,
            dropped: 0,
            limited: false,
            ended: false,
            error: None,
        }
    }

    /// Writes one record at `t_ms`. `limit` and `log_end` are the writer's own: passed here
    /// they are dropped.
    pub fn write(&mut self, t_ms: i64, record: &Record) -> WriteOutcome {
        if matches!(record, Record::Limit(_) | Record::LogEnd(_)) {
            return self.drop_one();
        }
        match line(t_ms, record) {
            Some(text) => self.put(t_ms, &text),
            None => self.drop_one(),
        }
    }

    /// Writes a record that is not a [`Record`], in the shared envelope ([`envelope`]), under
    /// the same bound. For tools with their own record types.
    pub fn write_value(&mut self, t_ms: i64, kind: &str, fields: Value) -> WriteOutcome {
        if kind == "limit" || kind == "log_end" {
            return self.drop_one();
        }
        let text = envelope(t_ms, kind, fields);
        self.put(t_ms, &text)
    }

    /// Writes `log_end` with the counts so far (if it fits the bound) and flushes. Later
    /// records are dropped. Returns whether `log_end` was written; a second call writes
    /// nothing.
    pub fn finish(&mut self, t_ms: i64, reason: &str) -> bool {
        if self.ended || self.error.is_some() {
            return false;
        }
        self.ended = true;
        let end = Record::LogEnd(LogEnd {
            reason: reason.to_owned(),
            records: self.records,
            dropped: self.dropped,
            bytes: self.bytes,
        });
        let written = line(t_ms, &end).is_some_and(|text| self.emit(&text, self.bound, false));
        self.flush();
        written && self.error.is_none()
    }

    /// Flushes `W`. An error makes the writer inert.
    pub fn flush(&mut self) {
        if self.error.is_none()
            && let Err(e) = self.out.flush()
        {
            self.error = Some(e.kind());
        }
    }

    /// Whether an I/O error made the writer inert.
    #[must_use]
    pub const fn failed(&self) -> bool {
        self.error.is_some()
    }

    /// Kind of the first I/O error.
    #[must_use]
    pub const fn error_kind(&self) -> Option<io::ErrorKind> {
        self.error
    }

    /// Records written, `limit` included, `log_end` not.
    #[must_use]
    pub const fn records(&self) -> u64 {
        self.records
    }

    /// Bytes written, `log_end` included once written.
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Records dropped (saturates at `u64::MAX`).
    #[must_use]
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Whether the bound was reached.
    #[must_use]
    pub const fn limited(&self) -> bool {
        self.limited
    }

    /// Whether [`Self::finish`] was called.
    #[must_use]
    pub const fn ended(&self) -> bool {
        self.ended
    }

    /// The bound, bytes.
    #[must_use]
    pub const fn bound(&self) -> u64 {
        self.bound
    }

    /// The underlying writer.
    #[must_use]
    pub const fn get_ref(&self) -> &W {
        &self.out
    }

    /// Gives the underlying writer back, unflushed.
    #[must_use]
    pub fn into_inner(self) -> W {
        self.out
    }

    #[cfg(test)]
    pub(super) const fn set_dropped(&mut self, dropped: u64) {
        self.dropped = dropped;
    }

    fn drop_one(&mut self) -> WriteOutcome {
        if self.error.is_some() {
            return WriteOutcome::Inert;
        }
        self.dropped = self.dropped.saturating_add(1);
        WriteOutcome::Dropped
    }

    fn put(&mut self, t_ms: i64, text: &str) -> WriteOutcome {
        if self.error.is_some() {
            return WriteOutcome::Inert;
        }
        if self.ended || self.limited {
            return self.drop_one();
        }
        let budget = self.bound - self.reserve;
        if self.emit(text, budget, true) {
            return WriteOutcome::Written;
        }
        if self.error.is_some() {
            return WriteOutcome::Inert;
        }
        self.limited = true;
        let limit = Record::Limit(Limit { bytes: self.bound });
        if let Some(limit_line) = line(t_ms, &limit) {
            // Counted as a record when written; if even it does not fit, it is left out.
            let _ = self.emit(&limit_line, self.bound, true);
        }
        if self.error.is_some() {
            return WriteOutcome::Inert;
        }
        self.drop_one()
    }

    /// Writes `text` and a newline if the file stays within `cap`, counting it as a record if
    /// `count`. Returns whether it did.
    fn emit(&mut self, text: &str, cap: u64, count: bool) -> bool {
        let len = u64::try_from(text.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        if self.bytes.saturating_add(len) > cap {
            return false;
        }
        let result = self
            .out
            .write_all(text.as_bytes())
            .and_then(|()| self.out.write_all(b"\n"));
        match result {
            Ok(()) => {
                self.bytes = self.bytes.saturating_add(len);
                if count {
                    self.records = self.records.saturating_add(1);
                }
                true
            }
            Err(e) => {
                self.error = Some(e.kind());
                false
            }
        }
    }
}

/// The record as one line, without the newline. `None` if it cannot be serialised (it always
/// can; a map with non-string keys would be the only way).
pub(super) fn line(t_ms: i64, record: &Record) -> Option<String> {
    match serde_json::to_value(record).ok()? {
        Value::Object(mut map) => {
            let kind = map.remove("type");
            let kind = kind
                .as_ref()
                .and_then(Value::as_str)
                .unwrap_or(record.kind());
            Some(envelope(t_ms, kind, Value::Object(map)))
        }
        _ => None,
    }
}
