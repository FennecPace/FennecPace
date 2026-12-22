//! The JSON Lines log: one object per line, each with `t_ms` and `type` (keys are sorted).

use std::io::Write;

use fennecpace_scan::report::StepError;
use fennecpace_scan::runlog::envelope;
use fennecpace_scan::time::millis;
use serde_json::{Value, json};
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
        millis(self.start.elapsed())
    }

    /// Writes the `bluetooth` record: what the Bluetooth layer saw of the link. Why a link was
    /// lost is only there. Both parts come from [`fennecpace_scan::link`], which removes the
    /// addresses.
    pub fn record_bluetooth(&mut self, notes: &[StepError], trace: &[String]) {
        self.record("bluetooth", json!({ "notes": notes, "trace": trace }));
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
