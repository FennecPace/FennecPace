//! Everything after "connected", generic over [`Transport`]: reads, FTMS decoding, listening,
//! the optional control test, and the classification.
//!
//! The GATT table comes from the caller (btleplug discovery, or the simulator's fixed table),
//! because discovery is not part of the transport interface.

use std::collections::BTreeMap;
use std::time::Duration;

use fennecpace_ble::{GattTable, Properties};
use fennecpace_ftms::codec::feature::TargetSettingFeatures;
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use fennecpace_ftms::uuid::{self, expand};
use tokio::time::Instant;

use crate::abort::Abort;
use crate::classify::classify;
use crate::control::{self, ControlConsent, millis};
use crate::decode;
use crate::names;
use crate::report::{
    Classification, ControlSection, DecodedValue, FeatureClaims, FtmsSection, GattSection,
    ListenSection, Packet, ReadEntry, StepError, Subscription, UuidEntry,
};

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
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self {
            listen: DEFAULT_LISTEN,
            response_timeout: DEFAULT_RESPONSE_TIMEOUT,
        }
    }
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
    /// Every packet received.
    pub notifications: Vec<Packet>,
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

/// Collects packets with their time since the start.
#[derive(Debug)]
pub(crate) struct Recorder {
    start: Instant,
    packets: Vec<Packet>,
    counts: BTreeMap<String, usize>,
    mismatches: usize,
}

impl Recorder {
    pub(crate) fn new() -> Self {
        Self {
            start: Instant::now(),
            packets: Vec::new(),
            counts: BTreeMap::new(),
            mismatches: 0,
        }
    }

    pub(crate) fn now_ms(&self) -> u64 {
        millis(self.start.elapsed())
    }

    fn record(&mut self, n: &Notification, phase: Phase) -> u64 {
        let t_ms = self.now_ms();
        let decoded = decode::notification(n.characteristic, &n.value);
        let check = (n.characteristic == expand(uuid::TREADMILL_DATA))
            .then(|| decode::treadmill_length_check(&n.value));
        if check
            .as_ref()
            .is_some_and(|c| c.length_matches_flags == Some(false))
        {
            self.mismatches = self.mismatches.saturating_add(1);
        }
        let count = self
            .counts
            .entry(names::display(n.characteristic))
            .or_default();
        *count = count.saturating_add(1);
        self.packets.push(Packet {
            t_ms,
            phase: phase.name(),
            characteristic: UuidEntry::new(n.characteristic),
            raw_hex: names::hex(&n.value),
            length: n.value.len(),
            decoder: decoded.decoder,
            decoded: decoded.value,
            decode_error: decoded.error,
            treadmill_data: check,
        });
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
        None => value.read_error = Some("characteristic has no read property".to_owned()),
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
    let mut recorder = Recorder::new();
    let mut errors = Vec::new();
    let mut link_up = true;

    // Reads.
    let mut reads = Vec::new();
    let mut raw_reads: Vec<(u128, Result<Vec<u8>, String>)> = Vec::new();
    for (service, c) in gatt.characteristics() {
        if !c.properties.contains(Properties::READ) || !link_up || abort.is_set() {
            continue;
        }
        let result = transport.read(c.uuid).await;
        let mut entry = ReadEntry {
            service: names::uuid_text(service.uuid),
            characteristic: UuidEntry::new(c.uuid),
            raw_hex: None,
            length: None,
            text: None,
            error: None,
        };
        match &result {
            Ok(bytes) => {
                entry.raw_hex = Some(names::hex(bytes));
                entry.length = Some(bytes.len());
                if names::is_text(c.uuid) {
                    entry.text = Some(String::from_utf8_lossy(bytes).into_owned());
                }
            }
            Err(e) => {
                link_up &= !matches!(e, TransportError::Disconnected);
                entry.error = Some(e.to_string());
                errors.push(StepError::new(
                    format!("read {}", names::display(c.uuid)),
                    e,
                ));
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
                match transport.subscribe(uuid).await {
                    Ok(()) => sub.ok = true,
                    Err(e) => {
                        link_up &= !matches!(e, TransportError::Disconnected);
                        sub.error = Some(e.to_string());
                        errors.push(StepError::new(
                            format!("subscribe {}", names::display(uuid)),
                            &e,
                        ));
                    }
                }
            } else {
                sub.error = Some("characteristic has neither notify nor indicate".to_owned());
            }
            listen.subscriptions.push(sub);
            if !link_up {
                break;
            }
        }
    }
    if link_up && !abort.is_set() {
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

    if link_up && let Err(e) = transport.disconnect().await {
        errors.push(StepError::new("disconnect", e));
    }

    listen.counts = recorder.counts;
    listen.treadmill_data_length_mismatches = recorder.mismatches;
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
        notifications: recorder.packets,
        control,
        classification,
        errors,
    }
}
