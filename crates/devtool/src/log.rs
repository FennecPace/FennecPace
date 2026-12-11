//! The JSON Lines log: one object per line, each with `t_ms` and `type` (keys are sorted).

use std::io::Write;

use fennecpace_scan::runlog::envelope;
use serde_json::Value;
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
    ///
    /// The line is built by [`fennecpace_scan::runlog::envelope`], the envelope the app's
    /// session log shares, so its reader reads these files too.
    pub fn record(&mut self, kind: &str, fields: Value) {
        let t_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let line = envelope(t_ms, kind, fields);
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
