//! A session log turned into what the machine said, link by link.

use std::collections::{HashMap, VecDeque};

use fennecpace_ftms::uuid;
use fennecpace_scan::runlog::{
    DeviceKind, Entry, Link, LinkEvent, Record, RxSource, TxOp, char_uuid, hex_bytes,
};

use crate::ReplayError;

pub(crate) const CONTROL_POINT: u128 = uuid::expand(uuid::FITNESS_MACHINE_CONTROL_POINT);

/// FTMS control point response op code (FTMS §4.16.2.22).
const RESPONSE: u8 = 0x80;

/// How a recorded operation ended, in the transport's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    /// It worked; the value read (empty for subscribes and writes).
    Ok(Vec<u8>),
    /// `not_found`.
    NotFound,
    /// `att_error_0xNN`.
    Att(u8),
    /// `disconnected`.
    Disconnected,
    /// `timeout`: the operation never completed.
    Timeout,
    /// Any other failure text.
    Other(String),
}

impl Answer {
    fn from_result(ok: bool, failure: Option<&str>, hex: Option<&str>) -> Self {
        if ok {
            return Self::Ok(hex.and_then(hex_bytes).unwrap_or_default());
        }
        let failure = failure.unwrap_or("");
        if let Some(code) = failure
            .strip_prefix("att_error_0x")
            .and_then(|code| u8::from_str_radix(code, 16).ok())
        {
            return Self::Att(code);
        }
        match failure {
            "not_found" => Self::NotFound,
            "disconnected" => Self::Disconnected,
            "timeout" => Self::Timeout,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// A control point write the app made, with what the machine did about it.
#[derive(Debug, Clone)]
pub(crate) struct RecordedWrite {
    /// The octets, as hex.
    pub hex: String,
    /// Its `tx_result`; `None` when the log has none (cut off): answered as a success.
    pub result: Option<Answer>,
    /// The machine's indication: milliseconds after the write, and the octets.
    pub indication: Option<(i64, Vec<u8>)>,
    t_ms: i64,
}

/// A notification or indication at its time after link-up.
#[derive(Debug, Clone)]
pub(crate) struct Timed {
    pub offset_ms: i64,
    pub characteristic: u128,
    pub value: Vec<u8>,
}

/// One link, from `link up` to `link down` or the end of the log.
#[derive(Debug, Clone, Default)]
pub(crate) struct Segment {
    /// `t_ms` of the `link up`.
    pub up_ms: i64,
    /// Milliseconds after link-up at which the link goes down.
    pub end_offset_ms: i64,
    /// Notifications and indications that are not answers to a write, in log order.
    pub events: Vec<Timed>,
    /// Recorded subscribe results per characteristic, in order.
    pub subscribes: HashMap<u128, VecDeque<Answer>>,
    /// Recorded read results per characteristic, in order.
    pub reads: HashMap<u128, VecDeque<Answer>>,
    /// Recorded control point writes per op code (`None`: an empty write), in order.
    pub writes: HashMap<Option<u8>, VecDeque<RecordedWrite>>,
    /// Failed connects recorded between the previous link and this one: `t_ms` and error.
    pub refusals: Vec<(i64, String)>,
}

/// What the log holds for the machine, link by link.
#[derive(Debug, Clone, Default)]
pub(crate) struct Script {
    pub segments: VecDeque<Segment>,
}

/// A pending subscribe or read: where its answer goes.
enum Pending {
    Subscribe(u128, usize),
    Read(u128, usize),
    Write(Option<u8>, usize),
}

/// Answers by characteristic while the segment is built: a slot per operation, filled by its
/// result. A slot without a result is dropped.
type Slots = HashMap<u128, Vec<Option<Answer>>>;

#[derive(Default)]
struct Builder {
    segment: Segment,
    subscribes: Slots,
    reads: Slots,
    writes: HashMap<Option<u8>, Vec<RecordedWrite>>,
    pending: HashMap<u64, Pending>,
    setup: bool,
}

impl Builder {
    fn finish(mut self, end_ms: i64) -> (Segment, bool) {
        let fill = |slots: Slots| -> HashMap<u128, VecDeque<Answer>> {
            slots
                .into_iter()
                .map(|(c, answers)| (c, answers.into_iter().flatten().collect()))
                .collect()
        };
        self.segment.subscribes = fill(self.subscribes);
        self.segment.reads = fill(self.reads);
        self.segment.writes = self
            .writes
            .into_iter()
            .map(|(code, writes)| (code, writes.into_iter().collect()))
            .collect();
        self.segment.end_offset_ms = end_ms.saturating_sub(self.segment.up_ms).max(0);
        (self.segment, self.setup)
    }
}

/// Whether a link record is about the treadmill (the sensor's carry its device).
fn treadmill(link: &Link) -> bool {
    link.device
        .as_ref()
        .is_none_or(|d| d.kind != DeviceKind::HeartRateSensor)
}

impl Script {
    /// Reads the machine's side out of `entries`. See [`crate::ReplayTreadmill::from_entries`].
    pub(crate) fn build(entries: impl IntoIterator<Item = Entry>) -> Result<Self, ReplayError> {
        let mut script = Self::default();
        let mut current: Option<Builder> = None;
        let mut refusals: Vec<(i64, String)> = Vec::new();
        let mut any = false;
        let mut last_ms = i64::MIN;
        let mut first_setup: Option<(i64, bool)> = None;

        let mut close = |builder: Builder, end_ms: i64, script: &mut Self| {
            let up = builder.segment.up_ms;
            let (segment, setup) = builder.finish(end_ms);
            first_setup.get_or_insert((up, setup));
            script.segments.push_back(segment);
        };

        for Entry { t_ms, record } in entries {
            any = true;
            last_ms = last_ms.max(t_ms);
            match record {
                Record::Link(link) if treadmill(&link) => match link.event {
                    LinkEvent::Up => {
                        if let Some(builder) = current.take() {
                            close(builder, t_ms, &mut script);
                        }
                        current = Some(Builder {
                            segment: Segment {
                                up_ms: t_ms,
                                refusals: std::mem::take(&mut refusals),
                                ..Segment::default()
                            },
                            ..Builder::default()
                        });
                    }
                    LinkEvent::Down => {
                        if let Some(builder) = current.take() {
                            close(builder, t_ms, &mut script);
                        }
                    }
                    LinkEvent::ConnectFailed if current.is_none() => {
                        refusals.push((t_ms, link.error.unwrap_or_default()));
                    }
                    _ => {}
                },
                Record::Tx(tx) if tx.link => {
                    let Some(builder) = current.as_mut() else {
                        if script.segments.is_empty() {
                            return Err(ReplayError::MidSession { t_ms });
                        }
                        continue;
                    };
                    let Some(characteristic) = char_uuid(&tx.char) else {
                        continue;
                    };
                    match tx.op {
                        TxOp::Subscribe => {
                            builder.setup = true;
                            let slots = builder.subscribes.entry(characteristic).or_default();
                            builder
                                .pending
                                .insert(tx.id, Pending::Subscribe(characteristic, slots.len()));
                            slots.push(None);
                        }
                        TxOp::Read => {
                            builder.setup = true;
                            let slots = builder.reads.entry(characteristic).or_default();
                            builder
                                .pending
                                .insert(tx.id, Pending::Read(characteristic, slots.len()));
                            slots.push(None);
                        }
                        TxOp::Write => {
                            let hex = tx.hex.unwrap_or_default();
                            let op_code = hex_bytes(&hex).and_then(|v| v.first().copied());
                            let list = builder.writes.entry(op_code).or_default();
                            builder
                                .pending
                                .insert(tx.id, Pending::Write(op_code, list.len()));
                            list.push(RecordedWrite {
                                hex,
                                result: None,
                                indication: None,
                                t_ms,
                            });
                        }
                        TxOp::Unknown => {}
                    }
                }
                Record::TxResult(result) => {
                    let Some(builder) = current.as_mut() else {
                        continue;
                    };
                    let Some(pending) = builder.pending.remove(&result.id) else {
                        continue;
                    };
                    let answer = Answer::from_result(
                        result.ok,
                        result.failure.as_deref(),
                        result.hex.as_deref(),
                    );
                    match pending {
                        Pending::Subscribe(c, at) => {
                            if let Some(slot) =
                                builder.subscribes.get_mut(&c).and_then(|s| s.get_mut(at))
                            {
                                *slot = Some(answer);
                            }
                        }
                        Pending::Read(c, at) => {
                            if let Some(slot) =
                                builder.reads.get_mut(&c).and_then(|s| s.get_mut(at))
                            {
                                *slot = Some(answer);
                            }
                        }
                        Pending::Write(code, at) => {
                            if let Some(write) =
                                builder.writes.get_mut(&code).and_then(|w| w.get_mut(at))
                            {
                                write.result = Some(answer);
                            }
                        }
                    }
                }
                Record::Rx(rx) if rx.source == RxSource::Treadmill => {
                    let Some(builder) = current.as_mut() else {
                        if script.segments.is_empty() {
                            return Err(ReplayError::MidSession { t_ms });
                        }
                        continue;
                    };
                    let (Some(characteristic), Some(value)) =
                        (char_uuid(&rx.char), hex_bytes(&rx.hex))
                    else {
                        continue;
                    };
                    if characteristic == CONTROL_POINT {
                        // An answer: to the oldest unanswered write of its op code before it.
                        // One without such a write is not delivered.
                        if let [RESPONSE, op_code, ..] = value[..] {
                            let write = builder.writes.get_mut(&Some(op_code)).and_then(|list| {
                                list.iter_mut()
                                    .find(|w| w.indication.is_none() && w.t_ms <= t_ms)
                            });
                            if let Some(write) = write {
                                let delay = t_ms.saturating_sub(write.t_ms);
                                write.indication = Some((delay, value));
                            }
                        }
                        continue;
                    }
                    builder.segment.events.push(Timed {
                        offset_ms: t_ms.saturating_sub(builder.segment.up_ms).max(0),
                        characteristic,
                        value,
                    });
                }
                _ => {}
            }
        }
        if let Some(builder) = current.take() {
            close(builder, last_ms, &mut script);
        }
        if !any {
            return Err(ReplayError::Empty);
        }
        match first_setup {
            None => Err(ReplayError::NoLink),
            Some((t_ms, false)) => Err(ReplayError::NoSetup { t_ms }),
            Some((_, true)) => Ok(script),
        }
    }
}
