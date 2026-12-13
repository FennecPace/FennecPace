//! The record types. Optional fields are left out when empty and read as empty when missing;
//! enum values a reader does not know read as `unknown`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{FORMAT, VERSION};

/// One record. Serialised with its `type` tag (snake case); the writer adds `t_ms`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    /// First record: format, version, wall clock, app and platform.
    LogStart(LogStart),
    /// The settings and machine facts that shape control. Written at the start and again
    /// whenever one of them changes.
    Context(Context),
    /// A notification, indication or read value that came in.
    Rx(Rx),
    /// A subscribe, read or write the app started.
    Tx(Tx),
    /// How a [`Tx`] with the same `id` ended.
    TxResult(TxResult),
    /// What someone asked for, before any clamp.
    Intent(Intent),
    /// What an intent became after caps, machine range and increment.
    Resolved(Resolved),
    /// An intent that was not carried out.
    Refused(Refused),
    /// A target the belt controller set (one ramp step or a final target).
    Target(Target),
    /// One speed target of a ramp as it was handed to the link, with the goal of the ramp.
    RampStep(RampStep),
    /// A command that failed or timed out, as the controller saw it.
    CommandFailed(CommandFailed),
    /// Scanning, connecting and link changes.
    Link(Link),
    /// A change of the reconnect gate.
    Gate(Gate),
    /// What the write gate answered to a write after a reconnect: refused, or let through by
    /// the confirmation or by the reduce-only path of a latched Stop.
    GateAnswer(GateAnswer),
    /// A stop, with its cause.
    Stop(Stop),
    /// A workout step began.
    Step(Step),
    /// A run started or ended.
    Run(Run),
    /// Once a second: what is shown.
    Sample(Sample),
    /// Free text from the app, for debugging.
    Note(Note),
    /// Records the app dropped before they reached the writer.
    Gap(Gap),
    /// The size bound was reached: only `log_end` follows.
    Limit(Limit),
    /// Last record, with the writer's counts.
    LogEnd(LogEnd),
}

impl Record {
    /// Every `type` value of this version, in declaration order.
    pub const TYPES: &[&str] = &[
        "log_start",
        "context",
        "rx",
        "tx",
        "tx_result",
        "intent",
        "resolved",
        "refused",
        "target",
        "ramp_step",
        "command_failed",
        "link",
        "gate",
        "gate_answer",
        "stop",
        "step",
        "run",
        "sample",
        "note",
        "gap",
        "limit",
        "log_end",
    ];

    /// The `type` value of this record.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::LogStart(_) => "log_start",
            Self::Context(_) => "context",
            Self::Rx(_) => "rx",
            Self::Tx(_) => "tx",
            Self::TxResult(_) => "tx_result",
            Self::Intent(_) => "intent",
            Self::Resolved(_) => "resolved",
            Self::Refused(_) => "refused",
            Self::Target(_) => "target",
            Self::RampStep(_) => "ramp_step",
            Self::CommandFailed(_) => "command_failed",
            Self::Link(_) => "link",
            Self::Gate(_) => "gate",
            Self::GateAnswer(_) => "gate_answer",
            Self::Stop(_) => "stop",
            Self::Step(_) => "step",
            Self::Run(_) => "run",
            Self::Sample(_) => "sample",
            Self::Note(_) => "note",
            Self::Gap(_) => "gap",
            Self::Limit(_) => "limit",
            Self::LogEnd(_) => "log_end",
        }
    }
}

/// `log_start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogStart {
    /// Always [`FORMAT`].
    pub format: String,
    /// The format version, [`VERSION`] when written by this module.
    pub version: u32,
    /// Wall clock at `t_ms` 0, Unix milliseconds.
    pub wall_ms: i64,
    /// Name of the writing program, e.g. `fennecpace`.
    pub app: String,
    /// Its version.
    pub app_version: String,
    /// `std::env::consts::OS`.
    pub os: String,
    /// `std::env::consts::ARCH`.
    pub arch: String,
    /// The device the session starts with; `None` when the log starts before any connect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceInfo>,
    /// Whether heart rate is recorded in this file (the user is told).
    pub heart_rate_included: bool,
}

impl LogStart {
    /// A header for this format and version, on this platform.
    #[must_use]
    pub fn new(wall_ms: i64, app: &str, app_version: &str) -> Self {
        Self {
            format: FORMAT.to_owned(),
            version: VERSION,
            wall_ms,
            app: app.to_owned(),
            app_version: app_version.to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            device: None,
            heart_rate_included: false,
        }
    }
}

/// A device without its address or id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// What it is.
    pub kind: DeviceKind,
    /// The advertised name, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether it is the app's simulator.
    #[serde(default)]
    pub simulated: bool,
}

/// Kind of device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    /// A fitness machine.
    Treadmill,
    /// A heart-rate sensor.
    HeartRateSensor,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// `context`. Every part is optional, so the app can write what it knows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    /// The user's settings that shape control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<ControlSettings>,
    /// Keys of the features that are on.
    #[serde(default)]
    pub flags: Vec<String>,
    /// What the connected machine reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineInfo>,
    /// The run being set up or running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunSetup>,
}

/// Settings that shape control, raw units.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlSettings {
    /// Speed cap, 0.01 km/h.
    pub max_speed_raw: u16,
    /// Incline cap, 0.1 %.
    pub max_incline_raw: i16,
    /// Ramp rate, 0.01 km/h per second.
    pub ramp_raw_per_s: u16,
    /// Speed the gentle stop slows to, 0.01 km/h.
    pub gentle_stop_raw: u16,
    /// Display units, e.g. `metric` or `imperial`.
    pub units: String,
}

/// What the machine reported at connect, raw.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineInfo {
    /// Fitness Machine Feature value as hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features_hex: Option<String>,
    /// Supported Speed Range, 0.01 km/h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_range: Option<RangeRaw>,
    /// Supported Inclination Range, 0.1 %.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incline_range: Option<RangeRaw>,
    /// The app's mode for this machine (e.g. `full_control`, `data_only`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Control state (e.g. `granted`, `refused`, `not_requested`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<String>,
}

/// A supported range, raw units.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeRaw {
    /// Minimum.
    pub minimum_raw: i32,
    /// Maximum.
    pub maximum_raw: i32,
    /// Increment.
    pub increment_raw: i32,
}

/// The run in a [`Context`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSetup {
    /// Kind of run.
    pub kind: RunKind,
    /// The workout, for a workout run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workout: Option<WorkoutInfo>,
}

/// Kind of run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    /// Free run, speed set by hand.
    Free,
    /// A workout.
    Workout,
    /// The check's control test.
    Check,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// A workout as it was run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkoutInfo {
    /// Its name.
    pub name: String,
    /// Its steps in order.
    #[serde(default)]
    pub steps: Vec<WorkoutStep>,
}

/// One workout step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkoutStep {
    /// Duration, seconds.
    pub duration_s: u32,
    /// Speed, 0.01 km/h.
    pub speed_raw: u16,
    /// Incline, 0.1 %.
    pub incline_raw: i16,
}

/// `rx`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rx {
    /// Characteristic ([`super::char_text`]).
    pub char: String,
    /// Raw value, lower-case hex.
    pub hex: String,
    /// Decoded value, if a decoder exists and succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoded: Option<Value>,
    /// Decoder error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode_error: Option<String>,
    /// Which link it came from.
    pub source: RxSource,
}

/// Which link a value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RxSource {
    /// The treadmill.
    Treadmill,
    /// The heart-rate sensor.
    Sensor,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// `tx`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tx {
    /// What was started.
    pub op: TxOp,
    /// Pairs it with its [`TxResult`]; unique within a log.
    pub id: u64,
    /// Characteristic ([`super::char_text`]).
    pub char: String,
    /// Written value as hex (writes only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    /// Decoded write ([`crate::decode::write`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoded: Option<Value>,
    /// Decoder error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode_error: Option<String>,
    /// Whether the link was up, as far as the app knew.
    pub link: bool,
}

/// A GATT operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxOp {
    /// Subscribe to notifications or indications.
    Subscribe,
    /// Read.
    Read,
    /// Write.
    Write,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// `tx_result`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxResult {
    /// The operation.
    pub op: TxOp,
    /// The [`Tx::id`].
    pub id: u64,
    /// Whether it succeeded (for a control point write: the write went out; the answer
    /// comes as an `rx`).
    pub ok: bool,
    /// Why not, scrubbed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    /// Value read, hex (reads only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
}

/// `intent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    /// Who asked.
    pub source: IntentSource,
    /// What, e.g. `set_speed`, `speed_up`, `start`, `pause`, `stop`.
    pub intent: String,
    /// The value asked for, raw, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_raw: Option<i32>,
}

/// Who asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentSource {
    /// The user.
    User,
    /// The workout engine.
    Workout,
    /// The check's control test.
    Check,
    /// The app itself: an intent that no user action, workout step or check asked for.
    App,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// Speed or incline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// Speed, 0.01 km/h.
    Speed,
    /// Incline, 0.1 %.
    Incline,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// `resolved`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    /// Which axis.
    pub axis: Axis,
    /// Asked for, raw.
    pub requested_raw: i32,
    /// What it became, raw.
    pub target_raw: i32,
    /// What changed it, e.g. `none`, `user_cap`, `machine_range`, `increment`.
    pub adjustment: String,
}

/// `refused`. Also the dev tool's record of the same name, which has `reason` only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    /// Why.
    pub reason: String,
    /// The intent refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    /// Its value, raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_raw: Option<i32>,
}

/// `target`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// Which axis.
    pub axis: Axis,
    /// The target sent now, raw.
    pub target_raw: i32,
    /// Where a ramp is heading, raw, if this is one step of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_raw: Option<i32>,
}

/// `ramp_step`: one speed target the belt controller handed to the link, as a step towards
/// `goal_raw`. Its answer is the `tx_result` of the write; the machine's acceptance shows in the
/// next `target`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RampStep {
    /// The speed target written, raw.
    pub written_raw: i32,
    /// Where the ramp is heading, raw, as the controller shows it after the write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_raw: Option<i32>,
    /// Written while a Stop is being carried out (a gentle stop, or the ramp down of a machine
    /// without its own Stop).
    #[serde(default)]
    pub stopping: bool,
}

/// `command_failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandFailed {
    /// The request, e.g. `set_target_speed`.
    pub request: String,
    /// Why, scrubbed (e.g. `timeout`, `control_not_permitted`).
    pub failure: String,
    /// The [`Tx::id`] of the write, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
}

/// `link`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// What happened.
    pub event: LinkEvent,
    /// Which device, if the event concerns one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceInfo>,
    /// `scan_result`: number of devices found (never the devices).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// `connect_failed`, `lost`: the error, scrubbed of addresses and ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `backoff`: wait before the next attempt, ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_ms: Option<u64>,
    /// `mode`, `control_changed`, `machine_changed`: the new value or a short detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Link {
    /// A link record with only the event set.
    #[must_use]
    pub const fn event(event: LinkEvent) -> Self {
        Self {
            event,
            device: None,
            count: None,
            error: None,
            backoff_ms: None,
            detail: None,
        }
    }
}

/// Link events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkEvent {
    /// A scan started.
    ScanStarted,
    /// A scan ended; `count` devices.
    ScanResult,
    /// Connecting.
    Connecting,
    /// The transport is up; setup is running.
    Up,
    /// Setup done, usable.
    Connected,
    /// The link was lost.
    Lost,
    /// The transport reported the link closed, whoever closed it.
    Down,
    /// A connect attempt failed.
    ConnectFailed,
    /// The user is asked to confirm after a reconnect.
    ConfirmOffer,
    /// The user confirmed.
    Confirmed,
    /// Control permission changed.
    ControlChanged,
    /// The app's mode for the machine changed.
    Mode,
    /// The machine reported different facts than before.
    MachineChanged,
    /// Waiting before the next reconnect attempt.
    Backoff,
    /// The user cancelled a connect or reconnect.
    Cancelled,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// `gate`: the reconnect gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate {
    /// New state, e.g. `closed`, `open`, `reduction_only`.
    pub state: String,
    /// Why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `gate_answer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateAnswer {
    /// `refused` or `permitted`.
    pub answer: String,
    /// Which way: `confirmation` (the user confirmed the reconnect), `reduction` (the
    /// reduce-only path of a latched Stop), `awaiting_confirmation` or `link_down` (why a
    /// write was refused).
    pub path: String,
    /// The request or intent, e.g. `set_target_speed`, `set_speed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// Its value, raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_raw: Option<i32>,
    /// More, e.g. what the writer could not see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `stop`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Stop {
    /// What caused it, e.g. `user`, `console`, `safety_key`, `link_lost`, `workout_end`.
    pub cause: String,
    /// How, e.g. `stop`, `pause`, `gentle`, `latched`.
    pub kind: String,
    /// `latched`: how long the Stop stays valid while it waits, ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_ms: Option<u64>,
    /// The first record after `latched`: how long the Stop waited latched, ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited_ms: Option<u64>,
    /// `in_progress` right after `latched` (the Stop is carried out): the time it had left, ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_ms: Option<u64>,
}

/// `step`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    /// Index, from 0.
    pub index: u32,
    /// Number of steps, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<u32>,
    /// Planned speed, raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_raw: Option<u16>,
    /// Planned incline, raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incline_raw: Option<i16>,
    /// Planned duration, s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u32>,
}

/// `run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// Start or end.
    pub event: RunEvent,
    /// Kind of run.
    pub kind: RunKind,
    /// `end`: why, e.g. `finished`, `stopped`, `link_lost`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Start or end of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEvent {
    /// Started.
    Start,
    /// Ended.
    End,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// `sample`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    /// Speed shown, raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_raw: Option<u16>,
    /// Incline shown, raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incline_raw: Option<i16>,
    /// Heart rate shown, bpm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hr: Option<u16>,
    /// Where the heart rate came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hr_source: Option<HrSource>,
    /// The app's phase, e.g. `idle`, `running`, `paused`, `stopping`.
    pub phase: String,
    /// Whether the run timers run.
    pub timers_running: bool,
}

/// Where a heart rate came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HrSource {
    /// The treadmill's data.
    Treadmill,
    /// An external sensor.
    Sensor,
    /// A value from a newer writer.
    #[serde(other)]
    Unknown,
}

/// `note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// The text, scrubbed by the caller if it can hold an error from the link.
    pub text: String,
}

/// `gap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// Records dropped since the last one written.
    pub dropped: u64,
}

/// `limit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limit {
    /// The bound, bytes.
    pub bytes: u64,
}

/// `log_end`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEnd {
    /// Why, e.g. `closed`, `app_exit`, `disabled`.
    pub reason: String,
    /// Records written before this one.
    pub records: u64,
    /// Records the writer dropped.
    pub dropped: u64,
    /// Bytes written before this one.
    pub bytes: u64,
}
