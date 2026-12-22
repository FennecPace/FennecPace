//! Everything after "connected", generic over [`Transport`]: reads, FTMS decoding, listening,
//! the optional control test, and the classification.
//!
//! The GATT table comes from the caller (btleplug discovery, or the simulator's fixed table),
//! because discovery is not part of the transport interface.

use std::collections::BTreeMap;
use std::time::Duration;

use fennecpace_ble::{GattTable, OPERATION_TIMEOUT, Properties};
use fennecpace_ftms::codec::feature::{FitnessMachineFeature, TargetSettingFeatures};
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use fennecpace_ftms::uuid::{self, expand};
use tokio::time::Instant;

use crate::abort::Abort;
use crate::classify::classify;
use crate::control::{self, ControlConsent};
use crate::decode;
use crate::names;
use crate::report::{
    Classification, ControlSection, DecodedValue, FeatureClaims, FtmsSection, GattSection,
    ListenSection, Packet, ReadEntry, StepError, Subscription, UuidEntry,
};
use crate::time::millis;

/// Default listen time.
pub const DEFAULT_LISTEN: Duration = Duration::from_secs(20);

/// Default control point response timeout.
pub const DEFAULT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Characteristics listened to, in subscription order.
pub const LISTENED: [u16; 4] = [
    uuid::TREADMILL_DATA,
    uuid::FITNESS_MACHINE_STATUS,
    uuid::TRAINING_STATUS,
    uuid::RSC_MEASUREMENT,
];

/// Inspection settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InspectOptions {
    /// How long to listen. Zero skips listening but still subscribes.
    pub listen: Duration,
    /// How long to wait for each control point response.
    pub response_timeout: Duration,
    /// Most packets kept in [`Inspection::notifications`]. Later ones are counted (in the
    /// listen counts and in [`Inspection::packets_dropped`]) but not kept. The command-line
    /// tool keeps every packet (`usize::MAX`); the app bounds its report with
    /// [`PACKET_LOG_LIMIT`].
    pub max_packets: usize,
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self {
            listen: DEFAULT_LISTEN,
            response_timeout: DEFAULT_RESPONSE_TIMEOUT,
            max_packets: usize::MAX,
        }
    }
}

/// The bound the app puts on each packet log of a report (the listen phase, and the control
/// test): 1000 packets. A machine that notifies four characteristics at 4 Hz fills it in about
/// a minute; a 20 s listen stays far below it.
pub const PACKET_LOG_LIMIT: usize = 1000;

/// Where an inspection is, for a caller that shows progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Reading every readable characteristic.
    Reading,
    /// Subscribed; listening for [`InspectOptions::listen`] from now.
    Listening,
    /// Listening is over; the link is being closed.
    Closing,
}

/// The parts of the report the inspection fills in.
#[derive(Debug, Clone)]
pub struct Inspection {
    /// GATT table.
    pub gatt: GattSection,
    /// Reads.
    pub reads: Vec<ReadEntry>,
    /// FTMS decoding.
    pub ftms: FtmsSection,
    /// Listening.
    pub listen: ListenSection,
    /// Every packet received, up to [`InspectOptions::max_packets`].
    pub notifications: Vec<Packet>,
    /// Packets received after [`InspectOptions::max_packets`] was reached: counted, not kept.
    pub packets_dropped: usize,
    /// Fitness Machine Feature as the codec decoded it, if it did.
    pub feature: Option<FitnessMachineFeature>,
    /// Supported Speed Range as the codec decoded it, if it did.
    pub speed_range: Option<SpeedRange>,
    /// Supported Inclination Range as the codec decoded it, if it did.
    pub inclination_range: Option<InclinationRange>,
    /// Whether the link dropped before the inspection closed it.
    pub link_lost: bool,
    /// The control test, if consent was given.
    pub control: Option<ControlSection>,
    /// The outcome.
    pub classification: Classification,
    /// Failed steps.
    pub errors: Vec<StepError>,
}

/// Which phase a packet arrived in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Listen,
    Control,
}

impl Phase {
    const fn name(self) -> &'static str {
        match self {
            Self::Listen => "listen",
            Self::Control => "control",
        }
    }
}

/// A bounded log of notifications and indications, decoded as in the report.
///
/// At most `limit` packets are kept, the first ones; every later packet is still counted per
/// characteristic and in [`PacketLog::dropped`]. The caller supplies the time of each packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketLog {
    limit: usize,
    packets: Vec<Packet>,
    dropped: usize,
    counts: BTreeMap<String, usize>,
    mismatches: usize,
}

impl PacketLog {
    /// An empty log that keeps at most `limit` packets. A limit of 0 keeps none.
    #[must_use]
    pub const fn new(limit: usize) -> Self {
        Self {
            limit,
            packets: Vec::new(),
            dropped: 0,
            counts: BTreeMap::new(),
            mismatches: 0,
        }
    }

    /// Records one packet that arrived `t_ms` after the log's start, in `phase` (`"listen"` or
    /// `"control"`).
    pub fn push(&mut self, t_ms: u64, phase: &'static str, characteristic: u128, value: &[u8]) {
        let check = (characteristic == expand(uuid::TREADMILL_DATA))
            .then(|| decode::treadmill_length_check(value));
        if check
            .as_ref()
            .is_some_and(|c| c.length_matches_flags == Some(false))
        {
            self.mismatches = self.mismatches.saturating_add(1);
        }
        let count = self
            .counts
            .entry(names::display(characteristic))
            .or_default();
        *count = count.saturating_add(1);
        if self.packets.len() >= self.limit {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        let decoded = decode::notification(characteristic, value);
        self.packets.push(Packet {
            t_ms,
            phase,
            characteristic: UuidEntry::new(characteristic),
            raw_hex: names::hex(value),
            length: value.len(),
            decoder: decoded.decoder,
            decoded: decoded.value,
            decode_error: decoded.error,
            treadmill_data: check,
        });
    }

    /// The packets kept, in arrival order.
    #[must_use]
    pub fn packets(&self) -> &[Packet] {
        &self.packets
    }

    /// The log's limit.
    #[must_use]
    pub const fn limit(&self) -> usize {
        self.limit
    }

    /// How many packets arrived after the limit was reached.
    #[must_use]
    pub const fn dropped(&self) -> usize {
        self.dropped
    }
}

/// Collects packets with their time since the start.
#[derive(Debug)]
pub(crate) struct Recorder {
    start: Instant,
    log: PacketLog,
}

impl Recorder {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            start: Instant::now(),
            log: PacketLog::new(limit),
        }
    }

    pub(crate) fn now_ms(&self) -> u64 {
        millis(self.start.elapsed())
    }

    fn record(&mut self, n: &Notification, phase: Phase) -> u64 {
        let t_ms = self.now_ms();
        self.log
            .push(t_ms, phase.name(), n.characteristic, &n.value);
        t_ms
    }
}

/// Why [`pump`] returned.
#[derive(Debug)]
pub(crate) enum Wake {
    Deadline,
    Aborted,
    Disconnected,
    Failed(String),
    /// A control point indication (value, arrival ms). Only when asked for.
    ControlPoint(Vec<u8>, u64),
}

/// Records notifications until the deadline, an abort, a link error, or (if `stop_on_cp`) a
/// control point indication. Abort and deadline are checked first, so a deadline in the past
/// returns without reading anything.
pub(crate) async fn pump<T: Transport>(
    transport: &mut T,
    deadline: Instant,
    abort: &mut Abort,
    recorder: &mut Recorder,
    phase: Phase,
    stop_on_cp: bool,
) -> Wake {
    let cp = expand(uuid::FITNESS_MACHINE_CONTROL_POINT);
    loop {
        if abort.is_set() {
            return Wake::Aborted;
        }
        if Instant::now() >= deadline {
            return Wake::Deadline;
        }
        tokio::select! {
            biased;
            () = abort.wait() => return Wake::Aborted,
            () = tokio::time::sleep_until(deadline) => return Wake::Deadline,
            result = transport.next_notification() => match result {
                Ok(n) => {
                    let t_ms = recorder.record(&n, phase);
                    if stop_on_cp && n.characteristic == cp {
                        return Wake::ControlPoint(n.value, t_ms);
                    }
                }
                Err(TransportError::Disconnected) => return Wake::Disconnected,
                Err(e) => return Wake::Failed(e.to_string()),
            },
        }
    }
}

/// Why a read or a subscription gave no result. The text goes into the report.
#[derive(Debug)]
enum Unanswered {
    Failed(TransportError),
    TimedOut,
    Aborted,
}

impl Unanswered {
    const fn link_lost(&self) -> bool {
        matches!(self, Self::Failed(TransportError::Disconnected))
    }

    /// An interruption by the user is not one of the check's errors.
    const fn is_error(&self) -> bool {
        !matches!(self, Self::Aborted)
    }
}

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(e) => e.fmt(f),
            Self::TimedOut => write!(f, "no answer within {} s", OPERATION_TIMEOUT.as_secs()),
            Self::Aborted => f.write_str("interrupted before an answer came"),
        }
    }
}

/// Waits for a read or a subscription, at most [`OPERATION_TIMEOUT`] and not past an abort.
async fn answered<R>(
    abort: &mut Abort,
    operation: impl Future<Output = Result<R, TransportError>>,
) -> Result<R, Unanswered> {
    tokio::select! {
        biased;
        () = abort.wait() => Err(Unanswered::Aborted),
        result = tokio::time::timeout(OPERATION_TIMEOUT, operation) => match result {
            Ok(result) => result.map_err(Unanswered::Failed),
            Err(_elapsed) => Err(Unanswered::TimedOut),
        },
    }
}

fn decoded_value<T>(
    gatt: &GattTable,
    reads: &[(u128, Result<Vec<u8>, String>)],
    characteristic: u16,
    decoder: impl Fn(&[u8]) -> Result<(T, serde_json::Value), fennecpace_ftms::codec::DecodeError>,
) -> (Option<DecodedValue>, Option<T>) {
    let uuid = expand(characteristic);
    if gatt.characteristic(uuid).is_none() {
        return (None, None);
    }
    let mut value = DecodedValue {
        raw_hex: None,
        length: None,
        decoded: None,
        decode_error: None,
        read_error: None,
    };
    let mut typed = None;
    match reads.iter().find(|(u, _)| *u == uuid).map(|(_, r)| r) {
        None => {
            let readable = gatt
                .characteristic(uuid)
                .is_some_and(|(_, c)| c.properties.contains(Properties::READ));
            value.read_error = Some(
                if readable {
                    "not read: the check ended before this value's turn"
                } else {
                    "characteristic has no read property"
                }
                .to_owned(),
            );
        }
        Some(Err(e)) => value.read_error = Some(e.clone()),
        Some(Ok(bytes)) => {
            value.raw_hex = Some(names::hex(bytes));
            value.length = Some(bytes.len());
            match decoder(bytes) {
                Ok((t, json)) => {
                    value.decoded = Some(json);
                    typed = Some(t);
                }
                Err(e) => value.decode_error = Some(e.to_string()),
            }
        }
    }
    (Some(value), typed)
}

/// Inspects a connected peripheral. Never fails: every problem is recorded in the result.
///
/// Read-only unless `consent` is given; see [`crate::control`] for what is written then. Closes
/// the link at the end.
pub async fn inspect<T: Transport>(
    transport: &mut T,
    gatt: &GattTable,
    options: &InspectOptions,
    consent: Option<ControlConsent>,
    abort: &mut Abort,
) -> Inspection {
    run(transport, gatt, options, consent, abort, &mut |_| {}).await
}

/// [`inspect`] without the control test: nothing is ever written to a characteristic value
/// (subscribing writes the client configuration descriptors only). `progress` is told each
/// [`Stage`] as it begins. This is the entry point of the app's "Check my treadmill".
pub async fn inspect_read_only<T: Transport>(
    transport: &mut T,
    gatt: &GattTable,
    options: &InspectOptions,
    abort: &mut Abort,
    progress: &mut (dyn FnMut(Stage) + Send),
) -> Inspection {
    run(transport, gatt, options, None, abort, progress).await
}

/// The Bond Management service. Its values are for a paired link: on one that is not paired a
/// treadmill can leave the read unanswered until the phone gives up and closes the link, which
/// ends the check. Nothing in it tells what a treadmill does.
const BOND_MANAGEMENT_SERVICE: u16 = 0x181E;

/// What the report says for a value that was left out for that reason.
pub const NEEDS_PAIRING: &str = "not read: this service needs a paired link";

async fn run<T: Transport>(
    transport: &mut T,
    gatt: &GattTable,
    options: &InspectOptions,
    consent: Option<ControlConsent>,
    abort: &mut Abort,
    progress: &mut (dyn FnMut(Stage) + Send),
) -> Inspection {
    let mut recorder = Recorder::new(options.max_packets);
    let mut errors = Vec::new();
    let mut link_up = true;
    progress(Stage::Reading);

    // Reads.
    let mut reads = Vec::new();
    let mut raw_reads: Vec<(u128, Result<Vec<u8>, String>)> = Vec::new();
    // The Fitness Machine service first: its values decide the verdict, and a link that does
    // not last should spend its time on them.
    let ftms_first = expand(uuid::FITNESS_MACHINE_SERVICE);
    let mut readable: Vec<_> = gatt.characteristics().collect();
    readable.sort_by_key(|(service, _)| service.uuid != ftms_first);
    for (service, c) in readable {
        if !c.properties.contains(Properties::READ) || !link_up || abort.is_set() {
            continue;
        }
        let mut entry = ReadEntry {
            service: names::uuid_text(service.uuid),
            characteristic: UuidEntry::new(c.uuid),
            raw_hex: None,
            length: None,
            text: None,
            error: None,
        };
        if service.uuid == expand(BOND_MANAGEMENT_SERVICE) {
            entry.error = Some(NEEDS_PAIRING.to_owned());
            reads.push(entry);
            continue;
        }
        let result = answered(abort, transport.read(c.uuid)).await;
        match &result {
            Ok(bytes) => {
                entry.raw_hex = Some(names::hex(bytes));
                entry.length = Some(bytes.len());
                if names::is_text(c.uuid) {
                    entry.text = Some(String::from_utf8_lossy(bytes).into_owned());
                }
            }
            Err(e) => {
                link_up &= !e.link_lost();
                entry.error = Some(e.to_string());
                if e.is_error() {
                    errors.push(StepError::new(
                        format!("read {}", names::display(c.uuid)),
                        e,
                    ));
                }
            }
        }
        raw_reads.push((c.uuid, result.map_err(|e| e.to_string())));
        reads.push(entry);
    }

    // FTMS decoding.
    let ftms_service = expand(uuid::FITNESS_MACHINE_SERVICE);
    let (feature, feature_typed) = decoded_value(
        gatt,
        &raw_reads,
        uuid::FITNESS_MACHINE_FEATURE,
        decode::feature,
    );
    let (speed_range, speed_typed): (_, Option<SpeedRange>) = decoded_value(
        gatt,
        &raw_reads,
        uuid::SUPPORTED_SPEED_RANGE,
        decode::speed_range,
    );
    let (inclination_range, incline_typed): (_, Option<InclinationRange>) = decoded_value(
        gatt,
        &raw_reads,
        uuid::SUPPORTED_INCLINATION_RANGE,
        decode::inclination_range,
    );
    let ftms = FtmsSection {
        service_present: gatt.has_service(ftms_service),
        control_point_present: gatt
            .characteristic(expand(uuid::FITNESS_MACHINE_CONTROL_POINT))
            .is_some(),
        feature,
        speed_range,
        inclination_range,
        characteristics: gatt
            .services
            .iter()
            .filter(|s| s.uuid == ftms_service)
            .flat_map(|s| s.characteristics.iter().map(|c| UuidEntry::new(c.uuid)))
            .collect(),
    };
    let claims = feature_typed.map(|f| FeatureClaims {
        speed_target: f.target_setting.contains(TargetSettingFeatures::SPEED),
        inclination_target: f
            .target_setting
            .contains(TargetSettingFeatures::INCLINATION),
    });

    // Listen.
    let mut listen = ListenSection {
        requested_ms: millis(options.listen),
        ended_by: "not_run",
        ..ListenSection::default()
    };
    if link_up && !abort.is_set() {
        for short in LISTENED {
            let uuid = expand(short);
            let Some((_, c)) = gatt.characteristic(uuid) else {
                continue;
            };
            let mut sub = Subscription {
                characteristic: UuidEntry::new(uuid),
                ok: false,
                error: None,
            };
            if c.properties.contains(Properties::NOTIFY)
                || c.properties.contains(Properties::INDICATE)
            {
                match answered(abort, transport.subscribe(uuid)).await {
                    Ok(()) => sub.ok = true,
                    Err(e) => {
                        link_up &= !e.link_lost();
                        sub.error = Some(e.to_string());
                        if e.is_error() {
                            errors.push(StepError::new(
                                format!("subscribe {}", names::display(uuid)),
                                &e,
                            ));
                        }
                    }
                }
            } else {
                sub.error = Some("characteristic has neither notify nor indicate".to_owned());
            }
            listen.subscriptions.push(sub);
            if !link_up || abort.is_set() {
                break;
            }
        }
    }
    if link_up && !abort.is_set() {
        progress(Stage::Listening);
        let started = recorder.now_ms();
        let deadline = Instant::now() + options.listen;
        let wake = pump(
            transport,
            deadline,
            abort,
            &mut recorder,
            Phase::Listen,
            false,
        )
        .await;
        listen.listened_ms = recorder.now_ms().saturating_sub(started);
        listen.ended_by = match wake {
            Wake::Deadline | Wake::ControlPoint(..) => "duration",
            Wake::Aborted => "interrupted",
            Wake::Disconnected => {
                link_up = false;
                errors.push(StepError::new("listen", TransportError::Disconnected));
                "disconnected"
            }
            Wake::Failed(e) => {
                errors.push(StepError::new("listen", e));
                "error"
            }
        };
    } else if abort.is_set() {
        listen.ended_by = "interrupted";
    }

    // Control.
    let mut control_outcome = None;
    let control = match consent {
        None => None,
        Some(consent) if link_up => {
            let (section, outcome, lost) = control::run(
                transport,
                gatt,
                (speed_typed.as_ref(), incline_typed.as_ref()),
                options,
                abort,
                &mut recorder,
                consent,
            )
            .await;
            link_up &= !lost;
            if let Some(reason) = &section.stopped_early {
                errors.push(StepError::new("control", reason));
            }
            control_outcome = Some(outcome);
            Some(section)
        }
        Some(_) => {
            errors.push(StepError::new(
                "control",
                "link lost before the control test",
            ));
            Some(ControlSection {
                consent: "typed_confirmation",
                response_timeout_ms: millis(options.response_timeout),
                steps: Vec::new(),
                stopped_early: Some("link lost before the control test; nothing sent".to_owned()),
            })
        }
    };

    progress(Stage::Closing);
    if link_up && let Err(e) = transport.disconnect().await {
        errors.push(StepError::new("disconnect", e));
    }

    let log = recorder.log;
    listen.counts = log.counts;
    listen.treadmill_data_length_mismatches = log.mismatches;
    let classification = classify(
        &ftms,
        gatt.has_service(expand(uuid::RUNNING_SPEED_AND_CADENCE_SERVICE)),
        claims,
        control.is_some(),
        control_outcome.as_ref(),
    );
    Inspection {
        gatt: GattSection::new(gatt),
        reads,
        ftms,
        listen,
        notifications: log.packets,
        packets_dropped: log.dropped,
        feature: feature_typed,
        speed_range: speed_typed,
        inclination_range: incline_typed,
        link_lost: !link_up,
        control,
        classification,
        errors,
    }
}
