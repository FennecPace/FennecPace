//! The JSON Lines log: one object per line, each with `t_ms` and `type` (keys are sorted).

use std::io::Write;

use serde_json::{Map, Value};
use tokio::time::Instant;

/// Writes records. A failing writer is reported once on stderr and then ignored: losing the log
/// must not keep the belt from being stopped.
pub struct Log {
    out: Box<dyn Write + Send>,
    start: Instant,
    failed: bool,
}

impl std::fmt::Debug for Log {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Log")
            .field("start", &self.start)
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl Log {
    /// A log whose `t_ms` counts from now.
    #[must_use]
    pub fn new(out: Box<dyn Write + Send>) -> Self {
        Self {
            out,
            start: Instant::now(),
            failed: false,
        }
    }

    /// Milliseconds since the log started, on the monotonic clock.
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        ms(self.start.elapsed())
    }

    /// Writes one record. `fields` should be an object; anything else is stored under `value`.
    pub fn record(&mut self, kind: &str, fields: Value) {
        let mut object = Map::new();
        object.insert("t_ms".to_owned(), Value::from(self.now_ms()));
        object.insert("type".to_owned(), Value::from(kind));
        match fields {
            Value::Object(map) => {
                for (k, v) in map {
                    object.entry(k).or_insert(v);
                }
            }
            Value::Null => {}
            other => {
                object.insert("value".to_owned(), other);
            }
        }
        let line = Value::Object(object).to_string();
        let written = writeln!(self.out, "{line}").and_then(|()| self.out.flush());
        if let Err(e) = written
            && !self.failed
        {
            self.failed = true;
            eprintln!("warning: writing the log failed, logging stops: {e}");
        }
    }
}

/// Whole milliseconds, saturating.
#[must_use]
pub fn ms(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}
