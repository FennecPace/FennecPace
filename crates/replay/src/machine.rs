//! [`ReplayTreadmill`] and its client end [`ReplayLink`].

use std::collections::{HashSet, VecDeque};
use std::future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use fennecpace_scan::names::hex;
use fennecpace_scan::runlog::{Entry, TxOp};

use crate::script::{Answer, CONTROL_POINT, Script, Segment};
use crate::{Divergence, Refused, ReplayError};

/// The treadmill of a recorded session log, played back on a virtual clock.
///
/// This handle is the machine. Its client end, the GATT link, is a [`ReplayLink`] from
/// [`ReplayTreadmill::connect`]; it implements [`Transport`]. Time moves only in
/// [`ReplayTreadmill::advance`].
///
/// What it plays, per recorded link (from `link up` to `link down`, or to the end of the log):
///
/// - **Setup.** A subscribe or read is answered with the next recorded result for the same
///   operation on the same characteristic: the recorded value, or the recorded failure.
///   `timeout` is played as a future that never completes; the caller's own timeout decides.
/// - **Notifications and indications** from the treadmill are delivered at their recorded time
///   after link-up, measured from this link's [`ReplayTreadmill::connect`], in log order (two
///   at the same `t_ms` keep their order). Only for subscribed characteristics. One recorded
///   before its link-up (out of order in the file) is due at once. Negative `t_ms` (a
///   pre-roll) count like any other.
/// - **Control point writes.** Each write is answered with the next recorded write of the same
///   op code: its recorded `tx_result`, and its recorded indication the same number of
///   milliseconds after the write. Different octets are a [`Divergence`]; the answer is the
///   recorded one all the same. A write the log has no answer for is accepted (write response
///   OK) and never answered, so the command times out in the caller; it is a divergence too.
/// - **Link events.** The link goes down once its clock has *passed* the recorded `link down`
///   (strictly after: what the app did in that millisecond comes first). A connect is refused
///   ([`Refused::NotYet`]) until the log's clock reaches the next recorded `link up`; the log's
///   clock is lined up with this one at the first connect.
/// - **End of the log.** The last link goes down once its clock has passed the latest `t_ms`
///   in the log, as if the machine went away. A silent link would leave the app waiting for data
///   that cannot come and hide where the recording stopped.
#[derive(Debug, Clone)]
pub struct ReplayTreadmill {
    machine: Arc<Mutex<Machine>>,
}

/// The client end of a link to a [`ReplayTreadmill`]. Implements [`Transport`].
///
/// Every future completes on its first poll except [`Transport::next_notification`] with
/// nothing due, and an operation whose recorded result is `timeout`. Once the link is down
/// (recorded, closed by the caller, or replaced by a newer connect), every call returns
/// [`TransportError::Disconnected`].
#[derive(Debug)]
pub struct ReplayLink {
    machine: Arc<Mutex<Machine>>,
    id: u64,
}

#[derive(Debug)]
struct Live {
    id: u64,
    segment: Segment,
    connected_at: Duration,
    next_event: usize,
    /// Indications owed for writes: due time after link-up, octets. Kept in due order.
    answers: VecDeque<(i64, Vec<u8>)>,
    subscribed: HashSet<u128>,
}

#[derive(Debug)]
struct Machine {
    script: Script,
    now: Duration,
    /// Log time minus virtual time, in ms; set by the first connect.
    shift: Option<i64>,
    link: Option<Live>,
    next_id: u64,
    divergences: Vec<Divergence>,
    waker: Option<Waker>,
}

/// What an operation does, decided under the lock.
enum Outcome<T> {
    Done(Result<T, TransportError>),
    Never,
}

/// The error of a replayed operation the log has no answer for.
#[derive(Debug)]
struct Unrecorded;

impl std::fmt::Display for Unrecorded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the session log has no answer for this operation")
    }
}

impl std::error::Error for Unrecorded {}

/// A recorded failure that is not an ATT error.
#[derive(Debug)]
struct RecordedFailure(String);

impl std::fmt::Display for RecordedFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "recorded failure: {}", self.0)
    }
}

impl std::error::Error for RecordedFailure {}

fn lock(machine: &Mutex<Machine>) -> MutexGuard<'_, Machine> {
    machine.lock().unwrap_or_else(PoisonError::into_inner)
}

fn millis(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

impl ReplayTreadmill {
    /// The machine of a log, at virtual time zero with nothing connected.
    ///
    /// `entries` are a log's records in file order, from [`fennecpace_scan::runlog::RunLogReader`]
    /// or built in memory. Records the machine does not need are skipped: the app's notes,
    /// the heart-rate sensor's values and link, `tx` records made without a link.
    ///
    /// # Errors
    ///
    /// [`ReplayError::Empty`] without records, [`ReplayError::MidSession`] when treadmill
    /// traffic comes before the first `link up` (recording started during a session),
    /// [`ReplayError::NoLink`] without any `link up`, [`ReplayError::NoSetup`] when the first
    /// link has no subscribe or read.
    pub fn from_entries(entries: impl IntoIterator<Item = Entry>) -> Result<Self, ReplayError> {
        let script = Script::build(entries)?;
        Ok(Self {
            machine: Arc::new(Mutex::new(Machine {
                script,
                now: Duration::ZERO,
                shift: None,
                link: None,
                next_id: 0,
                divergences: Vec::new(),
                waker: None,
            })),
        })
    }

    /// The machine of a log file's text. A cut-off last line ends the log; a bad line in the
    /// middle is skipped.
    ///
    /// # Errors
    ///
    /// [`ReplayError::Read`] when reading fails, the file is not a session log or its version
    /// is newer than this reader; else as [`Self::from_entries`].
    pub fn from_reader(source: impl std::io::BufRead) -> Result<Self, ReplayError> {
        use fennecpace_scan::runlog::{ReadError, RunLogReader};
        let mut entries = Vec::new();
        for item in RunLogReader::new(source) {
            match item {
                Ok(entry) => entries.push(entry),
                Err(
                    ReadError::Json { .. } | ReadError::Envelope { .. } | ReadError::Record { .. },
                ) => {}
                Err(error) => return Err(ReplayError::Read(error)),
            }
        }
        Self::from_entries(entries)
    }

    /// Moves the virtual clock forward. Notifications that come due wake a waiting
    /// [`Transport::next_notification`].
    pub fn advance(&self, by: Duration) {
        let mut m = lock(&self.machine);
        m.now = m.now.saturating_add(by);
        if let Some(waker) = m.waker.take() {
            waker.wake();
        }
    }

    /// Virtual time since the machine was made.
    #[must_use]
    pub fn now(&self) -> Duration {
        lock(&self.machine).now
    }

    /// The log's clock now (`t_ms`), once the first connect lined it up.
    #[must_use]
    pub fn log_ms(&self) -> Option<i64> {
        lock(&self.machine).log_ms()
    }

    /// Recorded links not connected yet.
    #[must_use]
    pub fn links_left(&self) -> usize {
        lock(&self.machine).script.segments.len()
    }

    /// Every divergence so far, oldest first.
    #[must_use]
    pub fn divergences(&self) -> Vec<Divergence> {
        lock(&self.machine).divergences.clone()
    }

    /// Opens the next recorded link. A link still open is dropped first.
    ///
    /// The first connect is always accepted and lines the log's clock up with the virtual
    /// one at the first `link up`.
    ///
    /// # Errors
    ///
    /// [`Refused::NotYet`] before the log's clock reaches the next `link up`, with the error
    /// the app recorded for its failed connects then; [`Refused::NoMoreLinks`] after the last
    /// recorded link.
    pub fn connect(&self) -> Result<ReplayLink, Refused> {
        let mut m = lock(&self.machine);
        let Some(up_ms) = m.script.segments.front().map(|s| s.up_ms) else {
            return Err(Refused::NoMoreLinks);
        };
        let now_ms = millis(m.now);
        let log_ms = *m.shift.get_or_insert(up_ms.saturating_sub(now_ms));
        let log_ms = now_ms.saturating_add(log_ms);
        if log_ms < up_ms {
            let refusals = m
                .script
                .segments
                .front()
                .map(|s| s.refusals.as_slice())
                .unwrap_or_default();
            let recorded = refusals
                .iter()
                .rev()
                .find(|(t, _)| *t <= log_ms)
                .or_else(|| refusals.first())
                .map(|(_, error)| error.clone());
            return Err(Refused::NotYet { recorded });
        }
        let Some(segment) = m.script.segments.pop_front() else {
            return Err(Refused::NoMoreLinks);
        };
        let id = m.next_id;
        m.next_id = m.next_id.wrapping_add(1);
        m.link = Some(Live {
            id,
            segment,
            connected_at: m.now,
            next_event: 0,
            answers: VecDeque::new(),
            subscribed: HashSet::new(),
        });
        if let Some(waker) = m.waker.take() {
            waker.wake();
        }
        Ok(ReplayLink {
            machine: Arc::clone(&self.machine),
            id,
        })
    }
}

impl Machine {
    fn log_ms(&self) -> Option<i64> {
        self.shift.map(|s| millis(self.now).saturating_add(s))
    }

    /// The live link `id` and its clock (ms since link-up), after ending it if its end is due.
    fn live(&mut self, id: u64) -> Result<(&mut Live, i64), TransportError> {
        let now = self.now;
        let ended = match &self.link {
            Some(live) if live.id == id => {
                let clock = millis(now.saturating_sub(live.connected_at));
                clock > live.segment.end_offset_ms && !live.has_due(clock)
            }
            _ => return Err(TransportError::Disconnected),
        };
        if ended {
            self.link = None;
            return Err(TransportError::Disconnected);
        }
        let live = self.link.as_mut().ok_or(TransportError::Disconnected)?;
        let clock = millis(now.saturating_sub(live.connected_at));
        Ok((live, clock))
    }

    fn diverge(&mut self, divergence: Divergence) {
        self.divergences.push(divergence);
    }

    fn answer(&mut self, id: u64, op: TxOp, characteristic: u128) -> Outcome<Vec<u8>> {
        let (live, clock) = match self.live(id) {
            Ok(live) => live,
            Err(e) => return Outcome::Done(Err(e)),
        };
        let t_ms = live.segment.up_ms.saturating_add(clock);
        let queue = match op {
            TxOp::Subscribe => &mut live.segment.subscribes,
            _ => &mut live.segment.reads,
        };
        let Some(answer) = queue.get_mut(&characteristic).and_then(VecDeque::pop_front) else {
            self.diverge(Divergence {
                t_ms,
                op,
                characteristic,
                expected_hex: None,
                got_hex: None,
            });
            return Outcome::Done(Err(TransportError::Backend(Box::new(Unrecorded))));
        };
        if op == TxOp::Subscribe && matches!(answer, Answer::Ok(_)) {
            live.subscribed.insert(characteristic);
        }
        self.play(id, answer, characteristic)
    }

    fn write(&mut self, id: u64, characteristic: u128, value: &[u8]) -> Outcome<()> {
        let (live, clock) = match self.live(id) {
            Ok(live) => live,
            Err(e) => return Outcome::Done(Err(e)),
        };
        let t_ms = live.segment.up_ms.saturating_add(clock);
        let got = hex(value);
        let recorded = if characteristic == CONTROL_POINT {
            live.segment
                .writes
                .get_mut(&value.first().copied())
                .and_then(VecDeque::pop_front)
        } else {
            None
        };
        let Some(recorded) = recorded else {
            self.diverge(Divergence {
                t_ms,
                op: TxOp::Write,
                characteristic,
                expected_hex: None,
                got_hex: Some(got),
            });
            return Outcome::Done(Ok(()));
        };
        let answer = recorded.result.unwrap_or(Answer::Ok(Vec::new()));
        if matches!(answer, Answer::Ok(_))
            && let Some((delay, octets)) = recorded.indication
        {
            let due = clock.saturating_add(delay);
            let at = live.answers.partition_point(|(d, _)| *d <= due);
            live.answers.insert(at, (due, octets));
        }
        if recorded.hex != got {
            self.diverge(Divergence {
                t_ms,
                op: TxOp::Write,
                characteristic,
                expected_hex: Some(recorded.hex),
                got_hex: Some(got),
            });
        }
        match self.play(id, answer, characteristic) {
            Outcome::Done(result) => Outcome::Done(result.map(|_| ())),
            Outcome::Never => Outcome::Never,
        }
    }

    /// A recorded answer as the transport gives it.
    fn play(&mut self, id: u64, answer: Answer, characteristic: u128) -> Outcome<Vec<u8>> {
        Outcome::Done(match answer {
            Answer::Ok(value) => Ok(value),
            Answer::NotFound => Err(TransportError::CharacteristicNotFound { characteristic }),
            Answer::Att(code) => Err(TransportError::ErrorResponse { code }),
            Answer::Disconnected => {
                // Once disconnected, always disconnected.
                if self.link.as_ref().is_some_and(|l| l.id == id) {
                    self.link = None;
                }
                Err(TransportError::Disconnected)
            }
            Answer::Timeout => return Outcome::Never,
            Answer::Other(text) => Err(TransportError::Backend(Box::new(RecordedFailure(text)))),
        })
    }

    fn poll_notification(
        &mut self,
        id: u64,
        waker: &Waker,
    ) -> Poll<Result<Notification, TransportError>> {
        let (live, clock) = match self.live(id) {
            Ok(live) => live,
            Err(e) => return Poll::Ready(Err(e)),
        };
        if let Some(notification) = live.take_due(clock) {
            return Poll::Ready(Ok(notification));
        }
        if clock > live.segment.end_offset_ms {
            self.link = None;
            return Poll::Ready(Err(TransportError::Disconnected));
        }
        self.waker = Some(waker.clone());
        Poll::Pending
    }

    fn close(&mut self, id: u64) {
        if self.link.as_ref().is_some_and(|l| l.id == id) {
            self.link = None;
        }
    }
}

impl Live {
    /// Whether something is due at `clock`. Recorded events for unsubscribed characteristics
    /// count: they are dropped when taken.
    fn has_due(&self, clock: i64) -> bool {
        self.answers.front().is_some_and(|(due, _)| *due <= clock)
            || self
                .segment
                .events
                .get(self.next_event)
                .is_some_and(|e| e.offset_ms <= clock)
    }

    /// The next notification due at `clock`: an owed indication first, then the recorded
    /// events in order. Events for characteristics not subscribed are dropped.
    fn take_due(&mut self, clock: i64) -> Option<Notification> {
        if self.answers.front().is_some_and(|(due, _)| *due <= clock)
            && let Some((_, value)) = self.answers.pop_front()
        {
            return Some(Notification {
                characteristic: CONTROL_POINT,
                value,
            });
        }
        while let Some(event) = self.segment.events.get(self.next_event) {
            if event.offset_ms > clock {
                break;
            }
            self.next_event += 1;
            if self.subscribed.contains(&event.characteristic) {
                return Some(Notification {
                    characteristic: event.characteristic,
                    value: event.value.clone(),
                });
            }
        }
        None
    }
}

impl ReplayLink {
    fn machine(&self) -> MutexGuard<'_, Machine> {
        lock(&self.machine)
    }
}

impl Transport for ReplayLink {
    async fn read(&mut self, characteristic: u128) -> Result<Vec<u8>, TransportError> {
        let outcome = self.machine().answer(self.id, TxOp::Read, characteristic);
        match outcome {
            Outcome::Done(result) => result,
            Outcome::Never => future::pending().await,
        }
    }

    async fn write(&mut self, characteristic: u128, value: &[u8]) -> Result<(), TransportError> {
        let outcome = self.machine().write(self.id, characteristic, value);
        match outcome {
            Outcome::Done(result) => result,
            Outcome::Never => future::pending().await,
        }
    }

    async fn subscribe(&mut self, characteristic: u128) -> Result<(), TransportError> {
        let outcome = self
            .machine()
            .answer(self.id, TxOp::Subscribe, characteristic);
        match outcome {
            Outcome::Done(result) => result.map(|_| ()),
            Outcome::Never => future::pending().await,
        }
    }

    /// Cancel-safe: a notification leaves the replay only in the poll that returns it.
    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        let id = self.id;
        future::poll_fn(|cx: &mut Context<'_>| self.machine().poll_notification(id, cx.waker()))
            .await
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        self.machine().close(self.id);
        Ok(())
    }
}
