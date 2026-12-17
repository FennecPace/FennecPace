//! The report: plain serialisable types, one per JSON object. See the crate docs for the schema.
//!
//! Every field is always present; absent values are `null`, never left out, so a reader can rely
//! on the shape. Field names are part of the format: renaming one needs a new
//! [`REPORT_VERSION`].

use std::collections::BTreeMap;

use fennecpace_ble::{Advertisement, GattTable};
use serde::Serialize;
use serde_json::Value;

use crate::names;

/// Version of the report format. Raised on any incompatible change to a field.
pub const REPORT_VERSION: u32 = 1;

/// The whole report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// [`REPORT_VERSION`].
    pub report_version: u32,
    /// The tool that wrote the report.
    pub tool: Tool,
    /// Operating system the tool ran on.
    pub os: Os,
    /// `"bluetooth"` or `"simulator"`.
    pub source: &'static str,
    /// Simulator profile name when `source` is `"simulator"`.
    pub simulator_profile: Option<String>,
    /// `"read_only"` or `"control"`.
    pub mode: &'static str,
    /// Start of the run, UTC, `YYYY-MM-DDTHH:MM:SSZ`.
    pub started_at_utc: String,
    /// End of the run, UTC.
    pub finished_at_utc: String,
    /// Settings the run used.
    pub settings: Settings,
    /// Adapters found (empty for the simulator or when none could be listed).
    pub adapters: Vec<AdapterEntry>,
    /// The scan.
    pub scan: ScanSection,
    /// The device that was inspected, if any.
    pub selected_device: Option<DeviceEntry>,
    /// The GATT table found by discovery, if connected.
    pub gatt: Option<GattSection>,
    /// One entry per readable characteristic.
    pub reads: Vec<ReadEntry>,
    /// FTMS-specific decoding.
    pub ftms: FtmsSection,
    /// The listening phase.
    pub listen: ListenSection,
    /// Every notification and indication received, in arrival order.
    pub notifications: Vec<Packet>,
    /// The control test, when `mode` is `"control"`.
    pub control: Option<ControlSection>,
    /// Probe outcome (A full control, B incline only, C data only, D no FTMS).
    pub classification: Classification,
    /// Every step that failed, in order.
    pub errors: Vec<StepError>,
    /// The Bluetooth layer's own trace of this run, one line per step: connect, MTU, service
    /// discovery, each read, write and subscription with its duration and result, and what
    /// ended the link. Time is in seconds since the tool's first Bluetooth step. Empty for
    /// the simulator.
    pub link_trace: Vec<String>,
}

/// Tool name and version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tool {
    /// `"fennecpace-scan"`, or `"fennecpace"` for a report written by the app.
    pub name: &'static str,
    /// Version of that tool.
    pub version: &'static str,
}

/// Operating system, from the Rust standard library constants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Os {
    /// `std::env::consts::OS`, for example `"linux"` or `"windows"`.
    pub family: &'static str,
    /// `std::env::consts::ARCH`.
    pub arch: &'static str,
}

/// Run settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Settings {
    /// Scan duration in milliseconds.
    pub scan_ms: u64,
    /// Listen duration in milliseconds.
    pub listen_ms: u64,
    /// Control point response timeout in milliseconds.
    pub response_timeout_ms: u64,
    /// `--device` value.
    pub device_filter: Option<String>,
    /// `--adapter` value.
    pub adapter_filter: Option<usize>,
}

/// One local adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdapterEntry {
    /// Index used by `--adapter`.
    pub index: usize,
    /// Platform description, or `null` if it could not be read.
    pub info: Option<String>,
}

/// The scan result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanSection {
    /// How long the scan ran, in milliseconds.
    pub duration_ms: u64,
    /// Every device seen.
    pub devices: Vec<DeviceEntry>,
}

/// A UUID with its readable forms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UuidEntry {
    /// Full UUID, lower case, hyphenated.
    pub uuid: String,
    /// `"0x1826"` for 16-bit assigned numbers, else `null`.
    pub short: Option<String>,
    /// Known label such as `"fitness_machine"`, else `null`.
    pub name: Option<&'static str>,
}

impl UuidEntry {
    /// Builds the entry for a 128-bit UUID.
    #[must_use]
    pub fn new(uuid: u128) -> Self {
        Self {
            uuid: names::uuid_text(uuid),
            short: names::short_text(uuid),
            name: names::label(uuid),
        }
    }
}

/// Which profiles a device advertises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ServiceFlags {
    /// Fitness Machine Service `0x1826`.
    pub ftms: bool,
    /// Running Speed and Cadence `0x1814`.
    pub rsc: bool,
    /// Heart Rate `0x180D`.
    pub heart_rate: bool,
}

/// Manufacturer specific data of one company identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManufacturerData {
    /// Company identifier, `"0x004c"` style.
    pub company_id: String,
    /// The data as hex.
    pub hex: String,
}

/// Service data of one service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceData {
    /// The service.
    pub service: UuidEntry,
    /// The data as hex.
    pub hex: String,
}

/// One device seen in the scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceEntry {
    /// Adapter that saw it.
    pub adapter_index: usize,
    /// Platform id, accepted by `--device`.
    pub id: String,
    /// Bluetooth address as the platform reports it.
    pub address: String,
    /// Advertised name.
    pub name: Option<String>,
    /// Signal strength in dBm.
    pub rssi: Option<i16>,
    /// Advertised transmit power in dBm.
    pub tx_power: Option<i16>,
    /// Profiles of interest.
    pub flags: ServiceFlags,
    /// Advertised services.
    pub services: Vec<UuidEntry>,
    /// Manufacturer data.
    pub manufacturer_data: Vec<ManufacturerData>,
    /// Service data.
    pub service_data: Vec<ServiceData>,
    /// ATT MTU of the link; only set on `selected_device`.
    pub mtu: Option<u16>,
}

impl DeviceEntry {
    /// Builds the entry from a scan result.
    #[must_use]
    pub fn new(adv: &Advertisement) -> Self {
        use fennecpace_ftms::uuid::{
            FITNESS_MACHINE_SERVICE, HEART_RATE_SERVICE, RUNNING_SPEED_AND_CADENCE_SERVICE, expand,
        };
        Self {
            adapter_index: adv.adapter_index,
            id: adv.id.clone(),
            address: adv.address.clone(),
            name: adv.name.clone(),
            rssi: adv.rssi,
            tx_power: adv.tx_power,
            flags: ServiceFlags {
                ftms: adv.advertises(expand(FITNESS_MACHINE_SERVICE)),
                rsc: adv.advertises(expand(RUNNING_SPEED_AND_CADENCE_SERVICE)),
                heart_rate: adv.advertises(expand(HEART_RATE_SERVICE)),
            },
            services: adv.services.iter().map(|u| UuidEntry::new(*u)).collect(),
            manufacturer_data: adv
                .manufacturer_data
                .iter()
                .map(|(id, data)| ManufacturerData {
                    company_id: format!("0x{id:04x}"),
                    hex: names::hex(data),
                })
                .collect(),
            service_data: adv
                .service_data
                .iter()
                .map(|(uuid, data)| ServiceData {
                    service: UuidEntry::new(*uuid),
                    hex: names::hex(data),
                })
                .collect(),
            mtu: None,
        }
    }
}

/// The GATT table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GattSection {
    /// Services in discovery order.
    pub services: Vec<GattServiceEntry>,
}

/// One service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GattServiceEntry {
    /// The service UUID.
    #[serde(flatten)]
    pub id: UuidEntry,
    /// Primary or secondary.
    pub primary: bool,
    /// Its characteristics.
    pub characteristics: Vec<GattCharacteristicEntry>,
}

/// One characteristic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GattCharacteristicEntry {
    /// The characteristic UUID.
    #[serde(flatten)]
    pub id: UuidEntry,
    /// Property names in bit order, for example `["read", "notify"]`.
    pub properties: Vec<&'static str>,
    /// The raw properties octet, `"0x12"` style.
    pub properties_raw: String,
    /// Descriptor UUIDs.
    pub descriptors: Vec<UuidEntry>,
}

impl GattSection {
    /// Builds the section from a discovered table.
    #[must_use]
    pub fn new(table: &GattTable) -> Self {
        Self {
            services: table
                .services
                .iter()
                .map(|s| GattServiceEntry {
                    id: UuidEntry::new(s.uuid),
                    primary: s.primary,
                    characteristics: s
                        .characteristics
                        .iter()
                        .map(|c| GattCharacteristicEntry {
                            id: UuidEntry::new(c.uuid),
                            properties: c.properties.names(),
                            properties_raw: format!("0x{:02x}", c.properties.bits()),
                            descriptors: c.descriptors.iter().map(|d| UuidEntry::new(*d)).collect(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

/// The read of one characteristic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadEntry {
    /// Service UUID.
    pub service: String,
    /// The characteristic.
    #[serde(flatten)]
    pub characteristic: UuidEntry,
    /// Value as hex; `null` if the read failed.
    pub raw_hex: Option<String>,
    /// Value length in octets; `null` if the read failed.
    pub length: Option<usize>,
    /// The value as text for string characteristics. Invalid UTF-8 is replaced with U+FFFD.
    pub text: Option<String>,
    /// The read error, verbatim.
    pub error: Option<String>,
}

/// A value decoded by the codec, with its raw bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DecodedValue {
    /// Value as hex; `null` if it could not be read.
    pub raw_hex: Option<String>,
    /// Value length in octets.
    pub length: Option<usize>,
    /// Decoded value; `null` on a read or decode error.
    pub decoded: Option<Value>,
    /// Decoder error, verbatim.
    pub decode_error: Option<String>,
    /// Read error, verbatim.
    pub read_error: Option<String>,
}

/// FTMS decoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct FtmsSection {
    /// Whether the GATT table holds the Fitness Machine Service.
    pub service_present: bool,
    /// Whether the control point characteristic exists.
    pub control_point_present: bool,
    /// Fitness Machine Feature `0x2acc`; `null` if absent.
    pub feature: Option<DecodedValue>,
    /// Supported Speed Range `0x2ad4`; `null` if absent.
    pub speed_range: Option<DecodedValue>,
    /// Supported Inclination Range `0x2ad5`; `null` if absent.
    pub inclination_range: Option<DecodedValue>,
    /// Every characteristic of the Fitness Machine Service.
    pub characteristics: Vec<UuidEntry>,
}

/// The listening phase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct ListenSection {
    /// Requested duration in milliseconds.
    pub requested_ms: u64,
    /// How long it actually listened, in milliseconds.
    pub listened_ms: u64,
    /// `"duration"`, `"interrupted"`, `"disconnected"`, `"error"` or `"not_run"`.
    pub ended_by: &'static str,
    /// One entry per subscription attempt.
    pub subscriptions: Vec<Subscription>,
    /// Number of packets per characteristic label, both phases.
    pub counts: BTreeMap<String, usize>,
    /// Number of Treadmill Data packets whose length does not match their flags.
    pub treadmill_data_length_mismatches: usize,
}

/// One subscription attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Subscription {
    /// The characteristic.
    #[serde(flatten)]
    pub characteristic: UuidEntry,
    /// Whether it succeeded.
    pub ok: bool,
    /// The error, verbatim.
    pub error: Option<String>,
}

/// One notification or indication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Packet {
    /// Milliseconds since the inspection started (just after connecting).
    pub t_ms: u64,
    /// `"listen"` or `"control"`.
    pub phase: &'static str,
    /// Sending characteristic.
    #[serde(flatten)]
    pub characteristic: UuidEntry,
    /// The value as hex.
    pub raw_hex: String,
    /// Value length in octets.
    pub length: usize,
    /// Decoder used: `"treadmill_data"`, `"fitness_machine_status"`,
    /// `"control_point_response"`, or `null` if there is none for this characteristic.
    pub decoder: Option<&'static str>,
    /// Decoded value; `null` without decoder or on error.
    pub decoded: Option<Value>,
    /// Decoder error, verbatim.
    pub decode_error: Option<String>,
    /// Flags and length check, for Treadmill Data only.
    pub treadmill_data: Option<LengthCheckEntry>,
}

/// Treadmill Data flags against packet length.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LengthCheckEntry {
    /// The flags field, `"0x0404"` style; `null` if the packet is shorter than 2 octets.
    pub flags: Option<String>,
    /// Names of the set flag bits. `"more_data"` set means Instantaneous Speed is absent.
    pub flag_bits_set: Vec<&'static str>,
    /// Length the flags announce under the current GATT Specification Supplement (pace fields
    /// `uint16`); `null` if flags are missing or reserved bits are set.
    pub expected_length: Option<usize>,
    /// Whether the length equals `expected_length`; `null` if that is unknown.
    pub length_matches_flags: Option<bool>,
    /// Expected length if each present pace field were one octet instead; `null` unless a pace
    /// bit is set.
    pub expected_length_if_pace_uint8: Option<usize>,
}

/// The control test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlSection {
    /// How the user consented: always `"typed_confirmation"`.
    pub consent: &'static str,
    /// Response timeout in milliseconds.
    pub response_timeout_ms: u64,
    /// Steps in order, including skipped ones.
    pub steps: Vec<ControlStep>,
    /// Why the sequence stopped before its end, or `null`.
    pub stopped_early: Option<String>,
}

/// One control step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlStep {
    /// `"subscribe_control_point"`, `"request_control"`, `"set_target_speed"` or
    /// `"set_target_inclination"`.
    pub action: &'static str,
    /// Whether anything was written to the control point (always `false` for the subscription).
    pub sent: bool,
    /// Why the step was not run.
    pub skipped_reason: Option<String>,
    /// Bytes written, as hex.
    pub request_hex: Option<String>,
    /// Target selection for the two set-target steps.
    pub target: Option<Value>,
    /// Time of the write, ms since inspection start.
    pub t_sent_ms: Option<u64>,
    /// Time the write (or subscription) completed, ms since inspection start.
    pub t_write_done_ms: Option<u64>,
    /// Write or subscription error, verbatim.
    pub error: Option<String>,
    /// The response indication, if one arrived in time.
    pub response: Option<ControlResponse>,
    /// Whether the response timeout passed with no matching response.
    pub timed_out: bool,
    /// Control point indications that arrived while waiting but answered another op code.
    pub unmatched_indications: Vec<String>,
}

/// A control point response indication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlResponse {
    /// Arrival, ms since inspection start.
    pub t_ms: u64,
    /// Arrival minus `t_sent_ms`.
    pub latency_ms: u64,
    /// The indication as hex.
    pub raw_hex: String,
    /// Request op code it answers, `"0x02"` style; `null` if undecodable.
    pub request_op_code: Option<String>,
    /// Result code, `"0x01"` style; `null` if the indication is too short.
    pub result_code: Option<String>,
    /// Result name: `"success"`, `"op_code_not_supported"`, `"invalid_parameter"`,
    /// `"operation_failed"`, `"control_not_permitted"`; `null` if undecodable.
    pub result: Option<&'static str>,
    /// Decoder error, verbatim.
    pub decode_error: Option<String>,
}

/// Probe classification: A full control, B incline only, C data only, D no FTMS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Classification {
    /// `"A"`, `"B"`, `"C"`, `"D"` or `"undetermined"`.
    pub outcome: &'static str,
    /// Short reading of the outcome.
    pub summary: String,
    /// Whether the run was read-only.
    pub read_only: bool,
    /// Facts the outcome rests on.
    pub evidence: Vec<String>,
    /// What the Fitness Machine Feature value claims; `null` if it was not decoded.
    pub feature_claims: Option<FeatureClaims>,
}

/// Target setting claims of the Fitness Machine Feature value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FeatureClaims {
    /// Target Setting Features bit 0.
    pub speed_target: bool,
    /// Target Setting Features bit 1.
    pub inclination_target: bool,
}

/// A failed step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepError {
    /// Which step.
    pub step: String,
    /// The error, verbatim.
    pub message: String,
}

impl StepError {
    /// Builds an entry.
    pub fn new(step: impl Into<String>, message: impl ToString) -> Self {
        Self {
            step: step.into(),
            message: message.to_string(),
        }
    }
}

/// A report written by the app's "Check my treadmill": the [`Report`] of the command-line tool
/// with one more top-level key, `app`. `tool` names the app and its version, `os` the platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppReport {
    /// The read-only inspection, in the format of the command-line tool. `control` is always
    /// `null`: the app's control test is in `app.control_test`.
    #[serde(flatten)]
    pub report: Report,
    /// What the app adds.
    pub app: AppSection,
}

/// What the app adds to a report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppSection {
    /// `"should_work"` (the machine claims control, not tested), `"data_only"`, `"not_ftms"`
    /// or `"unknown"` from the read-only check; with a control test that showed it,
    /// `"works"`, `"works_partly"` or `"control_failed"`.
    pub verdict: &'static str,
    /// The verdict in one sentence.
    pub verdict_reason: String,
    /// Further findings in plain words.
    pub notes: Vec<String>,
    /// Most packets kept in `notifications`.
    pub packet_limit: usize,
    /// Packets of the listen phase that arrived after the limit and were not kept.
    pub packets_dropped: usize,
    /// What was removed from this file before it was written, for example
    /// `"bluetooth_address"`.
    pub redacted: Vec<&'static str>,
    /// The control test, or `null` if it was not run.
    pub control_test: Option<ControlTest>,
}

/// The app's control test: a scripted sequence through the app's belt controller, with every
/// safety rule of a normal run in force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlTest {
    /// `"short"` or `"extended"`.
    pub kind: &'static str,
    /// Why the test ended: `"completed"`, `"user_stop"`, `"link_lost"`, `"step_failed"`,
    /// `"timeout"`, `"control_lost"`, `"could_not_connect"`, `"no_control"` or `"interrupted"`
    /// (the check was closed or the report exported while the test ran).
    pub ended_by: &'static str,
    /// `"worked"`, `"failed"`, `"not_tested"` or `"not_supported"`.
    pub speed_control: &'static str,
    /// `"worked"`, `"failed"`, `"not_tested"` or `"not_supported"`.
    pub incline_control: &'static str,
    /// `"worked"`, `"failed"`, `"not_tested"` or `"not_supported"` (the belt has to be stopped
    /// on the console).
    pub stop: &'static str,
    /// What the test found out about the machine, as the app will use it.
    pub findings: ControlFindings,
    /// The steps in order.
    pub steps: Vec<TestStep>,
    /// Most packets kept in `packets`.
    pub packet_limit: usize,
    /// Packets that arrived after the limit and were not kept.
    pub packets_dropped: usize,
    /// Every notification and indication received during the test, in arrival order, with
    /// `t_ms` since the test's start and phase `"control"`.
    pub packets: Vec<Packet>,
}

/// What a control test found out. Every value is `null` if the test did not get to it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ControlFindings {
    /// The first sequence that moved the belt: `"start"`, `"start-then-speed"` (the lowest speed
    /// right after Start), `"speed"` (the lowest speed alone) or `"speed-then-start"`.
    pub start: Option<&'static str>,
    /// Control was refused while the belt stood and granted while it ran.
    pub control_needs_running_belt: Option<bool>,
    /// Pause stopped the belt. Whether it moved again is the step "resume".
    pub pause: Option<bool>,
    /// The shortest time between two commands, in ms, at which every one of a few small speed
    /// changes was accepted and followed.
    pub spacing_ms: Option<u16>,
    /// The belt followed one speed change although control was refused.
    pub obeys_despite_refusal: Option<bool>,
}

/// One value written to, or answered by, the Fitness Machine Control Point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exchange {
    /// ms since the test's start.
    pub t_ms: u64,
    /// `"app"` for a write, `"treadmill"` for an answer.
    pub from: &'static str,
    /// The procedure: `"request_control"`, `"reset"`, `"set_target_speed"`,
    /// `"set_target_inclination"`, `"start_or_resume"`, `"stop"`, `"pause"` (an answer to the
    /// last two says `"stop_or_pause"`) or `"other"`.
    pub procedure: &'static str,
    /// For an answer: `"accepted"` or the name of the result code, as in
    /// [`TestStep::response`].
    pub result: Option<&'static str>,
    /// The octets as lower-case hex.
    pub raw_hex: String,
}

/// What the machine reported at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Sample {
    /// ms since the test's start.
    pub t_ms: u64,
    /// Belt speed in 0.01 km/h.
    pub speed_raw: Option<i32>,
    /// Inclination in 0.1 %.
    pub incline_raw: Option<i32>,
}

/// Most entries of [`TestStep::exchange`] and of [`TestStep::samples`] in one step. All packets
/// are in [`ControlTest::packets`] as well, within its own limit.
pub const STEP_LOG_LIMIT: usize = 200;

/// One step of the app's control test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestStep {
    /// `"console_start"` (the user starts the belt on the console), `"control"`
    /// (control is asked for with the belt running), `"stop"`,
    /// `"start_alone"`, `"start_then_speed"`, `"speed_only"`,
    /// `"speed_then_start"` (tries to start the belt, until one works), `"stop_between"`,
    /// `"try_anyway"` (one speed change after control was refused), `"spacing"`,
    /// `"speed_point"`, `"incline_point"`, `"pause"`, `"resume"`, `"reset"`,
    /// `"control_again"`. Reports of older versions also have a shorter test with `"start"`,
    /// `"speed_minimum"`, `"speed_up"`, `"speed_back"`, `"incline_up"`, `"incline_back"`.
    pub action: &'static str,
    /// When the step began, ms since the test's start.
    pub t_ms: u64,
    /// How long the step took, in ms.
    pub duration_ms: u64,
    /// The value asked for: speed in 0.01 km/h, inclination in 0.1 %, for `"spacing"` the time
    /// between two commands in ms. `null` for the other steps.
    pub asked_raw: Option<i32>,
    /// The value the belt controller resolved it to (caps and machine range applied); `null`
    /// if nothing was resolved.
    pub sent_raw: Option<i32>,
    /// `"0.01 km/h"`, `"0.1 %"`, `"ms"` or `null`.
    pub unit: Option<&'static str>,
    /// What came back: `"accepted"`, a control point result name (`"op_code_not_supported"`,
    /// `"invalid_parameter"`, `"operation_failed"`, `"control_not_permitted"`), `"timeout"`,
    /// `"unknown_result"`, `"write_failed"`, `"not_sent"`, `"link_lost"`, `"control_lost"`,
    /// `"skipped"`, `"console"` (the user had to do it on the console) or `"interrupted"`.
    pub response: &'static str,
    /// The value the machine reported at the end of the step, in the step's unit (belt speed
    /// for start and stop); `null` if it reported none.
    pub measured_raw: Option<i32>,
    /// Whether the measured value got to the value sent; `null` if that was not waited for.
    pub reached: Option<bool>,
    /// What the belt or the deck did: `"reached"`, `"late"` (reached, but
    /// slowly), `"held"` (went to another value), `"no_change"` or `"refused"`. `null`
    /// where nothing is measured. An accepted command alone is never
    /// `"reached"`.
    pub outcome: Option<&'static str>,
    /// What was written to the control point during the step and what came back, in order. At
    /// most [`STEP_LOG_LIMIT`] entries.
    pub exchange: Vec<Exchange>,
    /// The speed and inclination the machine reported during the step: each change, and at
    /// least one per second. At most [`STEP_LOG_LIMIT`] entries.
    pub samples: Vec<Sample>,
    /// Anything else worth knowing, in plain words.
    pub note: Option<String>,
}
