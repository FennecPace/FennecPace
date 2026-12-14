//! The driver's side of the session log: a tap that turns what passes through the driver into
//! records and hands them to a writer thread.
//!
//! [`Tap`] sees copies only: every input the model handled, every GATT step as the driver
//! hands it on, and the model's notes. It converts them to owned
//! [`Record`]s and puts them on a bounded channel with `try_send`. The writer thread
//! ([`writer`]) owns the file and does every bit of file work.
//!
//! The tap can never hold the driver up or hand it an error:
//!
//! - It does not block and does not wait: `try_send` only. A full channel drops the record,
//!   counts it, and the next record that fits is preceded by a `gap` record with the count.
//! - A writer that is gone (its thread ended, the file could not be opened or written) makes
//!   the tap inert for the rest of the recording; the UI then shows "Log stopped".
//! - No method returns a `Result`, and nothing the tap learns flows back into the model: the
//!   driver only copies [`Tap::status`] into the view.
//!
//! Timestamps are monotonic milliseconds since the log's first record; the driver passes its
//! own monotonic clock and the tap rebases it.
//!
//! Privacy: characteristics, raw values and decoded values only. A device is never named
//! here, and failure texts are plain enum names.

pub mod bundle;
pub mod writer;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError};
use std::time::Duration;

use fennecpace_ftms::session::{Characteristic, CommandId, GattFailure};
use fennecpace_scan::decode;
use fennecpace_scan::runlog::{
    Gap, Link, LinkEvent, LogStart, Record, Rx, RxSource, Tx, TxOp, TxResult, char_text,
};

use crate::model::view::LogStatus;
use crate::model::{GattResult, Input};

/// Records the channel to the writer holds. At a few records a second this is minutes of
/// slack; a writer that falls further behind loses records, counted.
pub const CHANNEL_CAPACITY: usize = 1024;

/// Longest wait for the writer to finish the file when the app closes.
pub const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// Most GATT steps remembered while their result is awaited.
const MAX_PENDING: usize = 256;

/// One GATT step as the driver hands it on, borrowed.
#[derive(Debug, Clone, Copy)]
pub enum Op<'a> {
    /// Enable notifications or indications.
    Subscribe(Characteristic),
    /// Read a value.
    Read(Characteristic),
    /// Write to the control point.
    Write {
        /// The id the result will carry.
        key: CommandId,
        /// The octets.
        value: &'a [u8],
    },
}

/// What the tap sends to the writer.
#[derive(Debug)]
pub enum Msg {
    /// Write this record.
    Record {
        /// Milliseconds since the log started.
        t_ms: i64,
        /// The record.
        record: Record,
    },
    /// Flush the file, then answer. The debug export waits for the answer on its own thread.
    Flush(Sender<()>),
    /// Write `log_end` with this reason and finish.
    End {
        /// Milliseconds since the log started.
        t_ms: i64,
        /// Why the log ends.
        reason: &'static str,
    },
}

/// What the writer tells the tap, without a channel back.
#[derive(Debug)]
pub struct Shared {
    status: AtomicU8,
}

const RECORDING: u8 = 0;
const FULL: u8 = 1;
const STOPPED: u8 = 2;

impl Default for Shared {
    fn default() -> Self {
        Self {
            status: AtomicU8::new(RECORDING),
        }
    }
}

impl Shared {
    /// The file reached its size bound.
    pub fn set_full(&self) {
        // A stopped log stays stopped.
        let _ = self
            .status
            .compare_exchange(RECORDING, FULL, Ordering::Relaxed, Ordering::Relaxed);
    }

    /// Writing failed.
    pub fn set_stopped(&self) {
        self.status.store(STOPPED, Ordering::Relaxed);
    }

    fn status(&self) -> LogStatus {
        match self.status.load(Ordering::Relaxed) {
            RECORDING => LogStatus::Recording,
            FULL => LogStatus::Full,
            _ => LogStatus::Stopped,
        }
    }
}

/// The tap's end of a running writer.
#[derive(Debug)]
pub struct Sink {
    /// Records go here.
    pub records: SyncSender<Msg>,
    /// What the writer reports.
    pub shared: Arc<Shared>,
    /// Closes when the writer has finished the file.
    pub done: Option<Receiver<()>>,
}

/// Starts a writer for a new log file. `None`: it could not be started.
pub type Start = Box<dyn FnMut() -> Option<Sink> + Send>;

/// The log tap. See the [module documentation](self).
pub struct Tap {
    start: Start,
    sink: Option<Sink>,
    enabled: bool,
    /// The writer is gone; nothing more is recorded until recording is switched off and on.
    stopped: bool,
    /// Records dropped since the last one that reached the channel.
    dropped: u64,
    /// The driver's clock at the log's first record.
    origin: i64,
    next_id: u64,
    writes: HashMap<CommandId, u64>,
    subscribes: VecDeque<(Characteristic, u64)>,
    reads: VecDeque<(Characteristic, u64)>,
}

impl std::fmt::Debug for Tap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tap")
            .field("enabled", &self.enabled)
            .field("stopped", &self.stopped)
            .field("dropped", &self.dropped)
            .finish_non_exhaustive()
    }
}

impl Tap {
    /// A tap that starts its writer with `start` when the first record comes.
    #[must_use]
    pub fn new(start: Start) -> Self {
        Self {
            start,
            sink: None,
            enabled: false,
            stopped: false,
            dropped: 0,
            origin: 0,
            next_id: 1,
            writes: HashMap::new(),
            subscribes: VecDeque::new(),
            reads: VecDeque::new(),
        }
    }

    /// A tap that never records: for a driver without a place for logs.
    #[must_use]
    pub fn inert() -> Self {
        Self::new(Box::new(|| None))
    }

    /// A tap that writes session logs into `dir`, or an inert one without a directory.
    #[must_use]
    pub fn in_dir(dir: Option<std::path::PathBuf>) -> Self {
        match dir {
            Some(dir) => Self::new(Box::new(move || {
                writer::spawn(writer::Config::new(dir.clone()))
            })),
            None => Self::inert(),
        }
    }

    /// What the run screen's chip shows.
    #[must_use]
    pub fn status(&self) -> LogStatus {
        if !self.enabled {
            LogStatus::Off
        } else if self.stopped {
            LogStatus::Stopped
        } else {
            self.sink
                .as_ref()
                .map_or(LogStatus::Recording, |sink| sink.shared.status())
        }
    }

    /// Records dropped and not yet reported in a `gap` record.
    #[must_use]
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }

    /// An input the model is about to handle, at `now_ms` on the driver's monotonic clock.
    /// Raw link traffic is recorded here; everything else is the model's to note.
    pub fn input(&mut self, now_ms: i64, input: &Input) {
        if !self.enabled || self.stopped {
            return;
        }
        let record = match input {
            Input::Notification {
                characteristic,
                value,
            } => {
                let decoded = decode::notification(*characteristic, value);
                Record::Rx(Rx {
                    char: char_text(*characteristic),
                    hex: hex(value),
                    decoded: decoded.value,
                    decode_error: decoded.error,
                    source: RxSource::Treadmill,
                })
            }
            Input::Gatt(result) => Record::TxResult(self.result(result)),
            Input::LinkUp => {
                // A new link: results of an older one will not come any more.
                self.writes.clear();
                self.subscribes.clear();
                self.reads.clear();
                Record::Link(Link::event(LinkEvent::Up))
            }
            Input::LinkDown => Record::Link(Link::event(LinkEvent::Down)),
            Input::SensorMeasurement(value) => Record::Rx(Rx {
                char: char_text(fennecpace_ble::heart_rate::MEASUREMENT),
                hex: hex(value),
                decoded: None,
                decode_error: None,
                source: RxSource::Sensor,
            }),
            Input::SensorLocation(value) => Record::Rx(Rx {
                char: char_text(fennecpace_ble::heart_rate::BODY_SENSOR_LOCATION),
                hex: hex(value),
                decoded: None,
                decode_error: None,
                source: RxSource::Sensor,
            }),
            _ => return,
        };
        self.push(now_ms, record);
    }

    /// A GATT step as the driver hands it to the link. `link`: whether there was a link to
    /// hand it to.
    pub fn op(&mut self, now_ms: i64, op: &Op<'_>, link: bool) {
        if !self.enabled || self.stopped {
            return;
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.writes.len() >= MAX_PENDING {
            self.writes.clear();
        }
        if self.subscribes.len() >= MAX_PENDING {
            self.subscribes.clear();
        }
        if self.reads.len() >= MAX_PENDING {
            self.reads.clear();
        }
        let record = match *op {
            Op::Subscribe(characteristic) => {
                self.subscribes.push_back((characteristic, id));
                Tx {
                    op: TxOp::Subscribe,
                    id,
                    char: char_text(characteristic.uuid()),
                    hex: None,
                    decoded: None,
                    decode_error: None,
                    link,
                }
            }
            Op::Read(characteristic) => {
                self.reads.push_back((characteristic, id));
                Tx {
                    op: TxOp::Read,
                    id,
                    char: char_text(characteristic.uuid()),
                    hex: None,
                    decoded: None,
                    decode_error: None,
                    link,
                }
            }
            Op::Write { key, value } => {
                self.writes.insert(key, id);
                let point = Characteristic::ControlPoint.uuid();
                let decoded = decode::write(point, value);
                Tx {
                    op: TxOp::Write,
                    id,
                    char: char_text(point),
                    hex: Some(hex(value)),
                    decoded: decoded.value,
                    decode_error: decoded.error,
                    link,
                }
            }
        };
        self.push(now_ms, Record::Tx(record));
    }

    /// Called after the model handled an input: follows the model's "recording" (`on`), then
    /// records its notes. Switching off ends the file; switching on again starts a new one.
    pub fn notes(&mut self, now_ms: i64, on: bool, notes: Vec<Record>) {
        if on != self.enabled {
            if self.enabled {
                self.end(now_ms, "disabled");
            }
            self.enabled = on;
            self.stopped = false;
            self.dropped = 0;
        }
        for note in notes {
            self.push(now_ms, note);
        }
    }

    /// Asks the writer to flush. The answer comes on the returned channel; waiting for it is
    /// for another thread. `None`: nothing is being written.
    pub fn flush(&mut self) -> Option<Receiver<()>> {
        let sink = self.sink.as_ref()?;
        let (ack, flushed) = std::sync::mpsc::channel();
        match sink.records.try_send(Msg::Flush(ack)) {
            Ok(()) => Some(flushed),
            Err(TrySendError::Full(_)) => None,
            Err(TrySendError::Disconnected(_)) => {
                self.die();
                None
            }
        }
    }

    /// Ends the log when the app closes: `log_end` is written and the file finished. Waits at
    /// most [`CLOSE_WAIT`] for the writer; call it only when nothing else is left to do.
    pub fn close(&mut self, now_ms: i64) {
        if let Some(done) = self.end(now_ms, "app_exit") {
            // Either the writer finished (the channel closed) or the wait ran out.
            let _ = done.recv_timeout(CLOSE_WAIT);
        }
        self.enabled = false;
    }

    /// Sends the end of the log and lets go of the writer. A full channel loses the message;
    /// the writer then ends the file itself when it sees the channel closed.
    fn end(&mut self, now_ms: i64, reason: &'static str) -> Option<Receiver<()>> {
        let mut sink = self.sink.take()?;
        let t_ms = now_ms.saturating_sub(self.origin);
        if self.dropped > 0 {
            let gap = Record::Gap(Gap {
                dropped: self.dropped,
            });
            if sink
                .records
                .try_send(Msg::Record { t_ms, record: gap })
                .is_ok()
            {
                self.dropped = 0;
            }
        }
        let _ = sink.records.try_send(Msg::End { t_ms, reason });
        sink.done.take()
    }

    fn result(&mut self, result: &GattResult) -> TxResult {
        match result {
            GattResult::Subscribed {
                characteristic,
                result,
            } => TxResult {
                op: TxOp::Subscribe,
                id: take(&mut self.subscribes, *characteristic),
                ok: result.is_ok(),
                failure: result.err().map(failure),
                hex: None,
            },
            GattResult::Read {
                characteristic,
                result,
            } => TxResult {
                op: TxOp::Read,
                id: take(&mut self.reads, *characteristic),
                ok: result.is_ok(),
                failure: result.as_ref().err().copied().map(failure),
                hex: result.as_ref().ok().map(|value| hex(value)),
            },
            GattResult::Written { id, result } => TxResult {
                op: TxOp::Write,
                // 0: a result without a recorded step (recording started in between).
                id: self.writes.remove(id).unwrap_or(0),
                ok: result.is_ok(),
                failure: result.err().map(failure),
                hex: None,
            },
        }
    }

    fn push(&mut self, now_ms: i64, record: Record) {
        if !self.enabled || self.stopped {
            return;
        }
        if self.sink.is_none() {
            let Some(sink) = (self.start)() else {
                self.stopped = true;
                return;
            };
            self.sink = Some(sink);
            self.origin = now_ms;
            let start = LogStart {
                heart_rate_included: true,
                ..LogStart::new(wall_ms(), "fennecpace", crate::update::build_version())
            };
            self.send(0, Record::LogStart(start));
        }
        self.send(now_ms.saturating_sub(self.origin), record);
    }

    fn send(&mut self, t_ms: i64, record: Record) {
        let Some(sink) = &self.sink else {
            return;
        };
        if self.dropped > 0 {
            let gap = Record::Gap(Gap {
                dropped: self.dropped,
            });
            match sink.records.try_send(Msg::Record { t_ms, record: gap }) {
                Ok(()) => self.dropped = 0,
                Err(TrySendError::Full(_)) => {
                    self.dropped = self.dropped.saturating_add(1);
                    return;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.die();
                    return;
                }
            }
        }
        match sink.records.try_send(Msg::Record { t_ms, record }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self.dropped = self.dropped.saturating_add(1),
            Err(TrySendError::Disconnected(_)) => self.die(),
        }
    }

    /// The writer is gone: inert from here on.
    fn die(&mut self) {
        self.sink = None;
        self.stopped = true;
    }
}

/// The id of the oldest pending step on `characteristic`; 0 if none was recorded.
fn take(pending: &mut VecDeque<(Characteristic, u64)>, characteristic: Characteristic) -> u64 {
    pending
        .iter()
        .position(|(c, _)| *c == characteristic)
        .and_then(|at| pending.remove(at))
        .map_or(0, |(_, id)| id)
}

/// A GATT failure in the log's words. Enum names only: no text from a platform.
fn failure(failure: GattFailure) -> String {
    match failure {
        GattFailure::NotFound => "not_found".to_owned(),
        GattFailure::Att(code) => format!("att_error_0x{code:02x}"),
        GattFailure::Disconnected => "disconnected".to_owned(),
        GattFailure::Timeout => "timeout".to_owned(),
        GattFailure::Other => "other".to_owned(),
    }
}

/// Wall clock, Unix milliseconds; 0 if the clock is before the epoch.
fn wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Lower-case hex.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
