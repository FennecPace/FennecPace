//! The session engine: one loop that owns the transport and the belt controller.
//!
//! Everything happens on one task. [`Engine::pump`] waits for the next of: Ctrl-C, a
//! notification, an operator line, the 100 ms tick, or a deadline, and handles it. Every input
//! goes to the [`BeltController`]; the GATT operations it asks for are performed in order by
//! [`Engine::flush`], each result fed straight back. The raw layer writes to the control point
//! itself, but only while the controller has nothing in flight or planned (see `exec`).
//!
//! Write guard: every controller write passes [`Engine::write_allowed`]. While stopping, only
//! Stop or Pause and speed targets at or below the belt speed the machine reports go out;
//! while a raw command waits for its answer, nothing from the controller goes out. A blocked
//! write is answered to the controller as failed, so it never waits for it.

mod exec;
mod experiment;

use std::collections::VecDeque;
use std::io::Write;
use std::time::Duration;

use fennecpace_ble::timed;
use fennecpace_core::control::belt::{BeltController, ControlConfig, Effect, Input, Intent};
use fennecpace_core::control::follow::MachineChange;
use fennecpace_core::safety::caps::{ResolvedIncline, ResolvedSpeed, UserCaps};
use fennecpace_core::units::{Incline, Speed};
use fennecpace_ftms::codec::DecodeError;
use fennecpace_ftms::codec::control_point::{OpCode, Request, Response, ResultCode};
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::codec::treadmill_data::{SINT16_NOT_AVAILABLE, TreadmillData};
use fennecpace_ftms::session::{
    Action, Capabilities, Characteristic, Event, GattFailure, RangeReport, SessionState,
};
use fennecpace_ftms::transport::{Notification, Transport, TransportError};
use fennecpace_scan::abort::Abort;
use fennecpace_scan::time::millis;
use fennecpace_scan::{decode, names};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::Instant;

use crate::consent::{BeltConsent, RawConsent};
use crate::log::Log;
use crate::num::{kmh, pct, secs};

/// How often time moves for the belt controller and the watchdog.
pub const TICK: Duration = Duration::from_millis(100);

/// Longest wait for the connect sequence.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);

/// Longest wait for the stop sequence before giving up and telling the operator.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Longest wait for a typed per-command confirmation.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

/// Most speed samples kept for the experiments.
const SAMPLE_LIMIT: usize = 10_000;

const CONTROL_POINT: u128 = Characteristic::ControlPoint.uuid();

/// Session settings from the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Session speed cap, 0.01 km/h. The highest cap of the session.
    pub max_speed: u16,
    /// Session incline cap, 0.1 %.
    pub max_incline: i16,
    /// Silence on Treadmill Data that ends the session while a target is active.
    pub watchdog: Duration,
    /// Longest wait for a control point response to a raw write.
    pub response_timeout: Duration,
}

/// Why the session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// `quit`.
    Quit,
    /// Standard input ended.
    EndOfInput,
    /// The script ran to its end.
    EndOfScript,
    /// Ctrl-C.
    Interrupted,
    /// A line was typed while a script ran.
    OperatorInterrupt,
    /// No Treadmill Data for this long while a target was active.
    Watchdog {
        /// Silence in milliseconds.
        silent_ms: u64,
    },
    /// The transport failed.
    TransportError(String),
    /// The machine sent something that could not be decoded.
    Unparseable(String),
    /// The link dropped.
    LinkLost,
    /// The connect sequence failed.
    SetupFailed(String),
}

impl End {
    /// Stable key for the log.
    #[must_use]
    pub const fn key(&self) -> &'static str {
        match self {
            Self::Quit => "quit",
            Self::EndOfInput => "end_of_input",
            Self::EndOfScript => "end_of_script",
            Self::Interrupted => "interrupted",
            Self::OperatorInterrupt => "operator_input_during_script",
            Self::Watchdog { .. } => "watchdog",
            Self::TransportError(_) => "transport_error",
            Self::Unparseable(_) => "unparseable",
            Self::LinkLost => "link_lost",
            Self::SetupFailed(_) => "setup_failed",
        }
    }

    /// Text for the operator and the log.
    #[must_use]
    pub fn detail(&self) -> String {
        match self {
            Self::Quit => "quit".to_owned(),
            Self::EndOfInput => "end of input".to_owned(),
            Self::EndOfScript => "end of script".to_owned(),
            Self::Interrupted => "interrupted (Ctrl-C)".to_owned(),
            Self::OperatorInterrupt => "a line was typed while the script ran".to_owned(),
            Self::Watchdog { silent_ms } => format!(
                "watchdog: no Treadmill Data for {} s while a target was active",
                secs(*silent_ms)
            ),
            Self::TransportError(e) => format!("transport error: {e}"),
            Self::Unparseable(e) => format!("unparseable data from the machine: {e}"),
            Self::LinkLost => "link lost".to_owned(),
            Self::SetupFailed(e) => format!("connect sequence failed: {e}"),
        }
    }

    /// Process exit code: 0 for an ending the operator chose, 130 for Ctrl-C, 1 otherwise.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Quit | Self::EndOfInput | Self::EndOfScript | Self::OperatorInterrupt => 0,
            Self::Interrupted => 130,
            Self::Watchdog { .. }
            | Self::TransportError(_)
            | Self::Unparseable(_)
            | Self::LinkLost
            | Self::SetupFailed(_) => 1,
        }
    }
}

/// How the stop sequence ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// The machine confirmed Stop.
    MachineStopConfirmed,
    /// The machine could not be stopped from here; the operator was told to use the console.
    StopOnConsole,
    /// Neither happened before [`STOP_TIMEOUT`]; the operator was told to use the console.
    TimedOut,
    /// The link is gone; nothing was sent.
    LinkLost,
    /// The connect sequence never finished, so nothing was sent to the belt.
    NotConnected,
}

impl StopOutcome {
    /// Stable key for the log.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::MachineStopConfirmed => "machine_stop_confirmed",
            Self::StopOnConsole => "stop_on_console",
            Self::TimedOut => "timed_out",
            Self::LinkLost => "link_lost",
            Self::NotConnected => "not_connected",
        }
    }
}

/// Where operator lines come from.
#[derive(Debug)]
pub struct Operator {
    script: Option<VecDeque<String>>,
    stdin: UnboundedReceiver<String>,
    stdin_open: bool,
    pending: VecDeque<String>,
}

impl Operator {
    /// Commands typed on standard input.
    #[must_use]
    pub const fn interactive(stdin: UnboundedReceiver<String>) -> Self {
        Self {
            script: None,
            stdin,
            stdin_open: true,
            pending: VecDeque::new(),
        }
    }

    /// Commands from a script. Standard input is still read: for confirmations, and any other
    /// line typed during the script stops it.
    #[must_use]
    pub fn script(lines: Vec<String>, stdin: UnboundedReceiver<String>) -> Self {
        Self {
            script: Some(lines.into()),
            stdin,
            stdin_open: true,
            pending: VecDeque::new(),
        }
    }

    const fn is_script(&self) -> bool {
        self.script.is_some()
    }

    /// The next standard input line. `None` once, at the end; after that it never completes.
    async fn recv(&mut self) -> Option<String> {
        if !self.stdin_open {
            return std::future::pending().await;
        }
        let line = self.stdin.recv().await;
        if line.is_none() {
            self.stdin_open = false;
        }
        line
    }
}

/// Who wrote to the control point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Controller,
    Raw,
}

impl Source {
    const fn key(self) -> &'static str {
        match self {
            Self::Controller => "controller",
            Self::Raw => "raw",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    source: Source,
    op: u8,
    sent_at: Instant,
}

/// A control point response as it arrived.
#[derive(Debug, Clone, Copy)]
struct Seen {
    source: Option<Source>,
    result: u8,
    latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Policy {
    Normal,
    /// A raw write waits for its answer.
    RawBusy,
    /// The stop sequence runs.
    Stopping,
}

enum Wake {
    Abort,
    Note(Result<Notification, TransportError>),
    Line(Option<String>),
    Tick,
    Deadline,
}

/// What [`Engine::pump`] returns.
enum Pumped {
    /// Something was handled; check your condition.
    Progress,
    /// An operator line, or `None` at the end of input.
    Line(Option<String>),
    /// The deadline passed.
    Deadline,
}

/// How a wait ended.
enum WaitEnd {
    Done,
    Deadline,
    /// An operator line cut it short.
    Interrupted,
    /// The session must end.
    Fatal,
}

/// The session. See the [module documentation](self).
pub struct Engine<T> {
    transport: T,
    ctl: BeltController,
    log: Log,
    out: Box<dyn Write + Send>,
    abort: Abort,
    abort_seen: bool,
    settings: Settings,
    /// Belt consent, held for the whole session.
    _consent: BeltConsent,
    raw: Option<RawConsent>,
    caps: UserCaps,
    link_up: bool,
    capabilities: Option<Capabilities>,
    last_data: Option<TreadmillData>,
    last_data_at: Instant,
    data_seq: u64,
    samples: VecDeque<(Instant, u16)>,
    last_tick: Instant,
    belt_active: bool,
    watchdog_armed: bool,
    policy: Policy,
    actions: VecDeque<Action>,
    in_flight: Option<Pending>,
    responses: Vec<Seen>,
    fatal: Option<End>,
    stopped_seen: bool,
    console_seen: bool,
    listening: bool,
    syncing: bool,
}

impl<T> std::fmt::Debug for Engine<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("link_up", &self.link_up)
            .field("policy", &self.policy)
            .field("fatal", &self.fatal)
            .finish_non_exhaustive()
    }
}

fn characteristic_name(uuid: u128) -> String {
    names::display(uuid)
}

/// The usable `(minimum, maximum, increment)` of a speed range report.
fn speed_range(
    report: &RangeReport<fennecpace_ftms::codec::range::SpeedRange>,
) -> Option<(u16, u16, u16)> {
    match report {
        RangeReport::Valid(r) => Some((r.minimum(), r.maximum(), r.increment())),
        _ => None,
    }
}

/// The usable `(minimum, maximum, increment)` of an inclination range report.
fn incline_range(
    report: &RangeReport<fennecpace_ftms::codec::range::InclinationRange>,
) -> Option<(i16, i16, u16)> {
    match report {
        RangeReport::Valid(r) => Some((r.minimum(), r.maximum(), r.increment())),
        _ => None,
    }
}

fn capabilities_json(c: &Capabilities) -> Value {
    let feature = c.feature.map(|f| {
        json!({
            "machine_bits": format!("0x{:08x}", f.machine.bits()),
            "target_setting_bits": format!("0x{:08x}", f.target_setting.bits()),
            "speed_target": f.target_setting.contains(
                fennecpace_ftms::codec::feature::TargetSettingFeatures::SPEED),
            "inclination_target": f.target_setting.contains(
                fennecpace_ftms::codec::feature::TargetSettingFeatures::INCLINATION),
        })
    });
    json!({
        "feature": feature,
        "speed_range": match speed_range(&c.speed_range) {
            Some((min, max, inc)) => json!({ "minimum_raw": min, "maximum_raw": max, "increment_raw": inc }),
            None => json!({ "unusable": format!("{:?}", c.speed_range) }),
        },
        "inclination_range": match incline_range(&c.inclination_range) {
            Some((min, max, inc)) => json!({ "minimum_raw": min, "maximum_raw": max, "increment_raw": inc }),
            None => json!({ "unusable": format!("{:?}", c.inclination_range) }),
        },
        "control_point": c.control_point,
        "status": c.status,
    })
}

/// The variant name of a value's `Debug` text: `NotWritten { .. }` gives `NotWritten`.
fn variant(debug: &str) -> &str {
    debug
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or(debug)
}

fn resolved_speed(r: &ResolvedSpeed) -> Value {
    json!({
        "requested_raw": r.requested.centi_kmh(),
        "target_raw": r.target.centi_kmh(),
        "adjustment": r.adjustment.map(|a| format!("{a:?}")),
    })
}

fn resolved_incline(r: &ResolvedIncline) -> Value {
    json!({
        "requested_raw": r.requested.deci_percent(),
        "target_raw": r.target.deci_percent(),
        "adjustment": r.adjustment.map(|a| format!("{a:?}")),
    })
}

/// Whether a request can make the belt or deck move.
fn moves_belt(bytes: &[u8]) -> bool {
    match Request::decode(bytes) {
        Ok(
            Request::SetTargetSpeed(_) | Request::SetTargetInclination(_) | Request::StartOrResume,
        ) => true,
        Ok(Request::RequestControl | Request::Reset | Request::StopOrPause(_)) => false,
        // Unknown octets: assume the worst.
        Err(_) => true,
    }
}

impl<T: Transport> Engine<T> {
    /// A session over a connected transport. Writes the `session_start` record.
    #[expect(
        clippy::too_many_arguments,
        reason = "everything a session needs, passed once"
    )]
    pub fn new(
        transport: T,
        consent: BeltConsent,
        raw: Option<RawConsent>,
        settings: Settings,
        mut log: Log,
        out: Box<dyn Write + Send>,
        abort: Abort,
        header: Value,
    ) -> Self {
        let caps = UserCaps::new(
            Speed::from_centi_kmh(settings.max_speed),
            Incline::from_deci_percent(settings.max_incline),
        );
        log.record("session_start", header);
        let now = Instant::now();
        Self {
            transport,
            ctl: BeltController::new(ControlConfig::default(), caps),
            log,
            out,
            abort,
            abort_seen: false,
            settings,
            _consent: consent,
            raw,
            caps,
            link_up: false,
            capabilities: None,
            last_data: None,
            last_data_at: now,
            data_seq: 0,
            samples: VecDeque::new(),
            last_tick: now,
            belt_active: false,
            watchdog_armed: true,
            policy: Policy::Normal,
            actions: VecDeque::new(),
            in_flight: None,
            responses: Vec::new(),
            fatal: None,
            stopped_seen: false,
            console_seen: false,
            listening: false,
            syncing: false,
        }
    }

    /// Runs the session to its end: connect sequence, commands, stop sequence, footer, close.
    pub async fn run(&mut self, ops: &mut Operator) -> End {
        let end = match self.connect(ops).await {
            Ok(()) => self.commands(ops).await,
            Err(end) => end,
        };
        if end != End::LinkLost {
            self.say(&format!("ending: {}", end.detail()));
        }
        let stop = self.shutdown(ops).await;
        self.log.record(
            "session_end",
            json!({
                "reason": end.key(),
                "detail": end.detail(),
                "stop_outcome": stop.key(),
                "exit_code": end.exit_code(),
            }),
        );
        if self.link_up {
            // The session is over and logged; a failed disconnect changes nothing for it.
            let _ = timed(self.transport.disconnect()).await;
        }
        end
    }

    /// Gives the transport and the log back after [`Self::run`], for what the transport still
    /// knows about the link.
    pub fn into_parts(self) -> (T, Log) {
        (self.transport, self.log)
    }

    // --- output ---------------------------------------------------------------------------

    fn say(&mut self, text: &str) {
        // The JSONL log is the record; a terminal that cannot be written to changes nothing.
        let _ = writeln!(self.out, "{text}").and_then(|()| self.out.flush());
    }

    fn loud(&mut self, text: &str) {
        self.say(&format!("!!! {text}"));
    }

    fn set_fatal(&mut self, end: End) {
        if self.fatal.is_none() {
            self.fatal = Some(end);
        }
    }

    // --- connect --------------------------------------------------------------------------

    async fn connect(&mut self, ops: &mut Operator) -> Result<(), End> {
        self.link_up = true;
        self.last_data_at = Instant::now();
        self.feed(Input::Session(Event::LinkUp));
        self.flush().await;
        let deadline = Instant::now() + CONNECT_TIMEOUT;
        loop {
            if let Some(end) = self.fatal.take() {
                return Err(end);
            }
            match self.ctl.session_state() {
                SessionState::Ready => break,
                SessionState::Failed(failure) => {
                    return Err(End::SetupFailed(format!("{failure:?}")));
                }
                SessionState::Idle | SessionState::Connecting => {}
            }
            if let Pumped::Deadline = self.pump(ops, Some(deadline), false).await {
                return Err(End::SetupFailed("connect sequence timed out".to_owned()));
            }
        }
        let control = self.ctl.control();
        let mode = self.ctl.mode();
        let caps = self.capabilities.as_ref().map(capabilities_json);
        self.log.record(
            "connected",
            json!({
                "capabilities": caps,
                "control": format!("{control:?}"),
                "mode": mode.map(|m| format!("{m:?}")),
            }),
        );
        self.say(&format!(
            "connected: control {control:?}, mode {}",
            mode.map_or_else(|| "unknown".to_owned(), |m| format!("{m:?}"))
        ));
        if self.capabilities.is_some_and(|c| !c.control_point) {
            self.say(
                "no control point: data only. Control commands are unavailable; listening works.",
            );
        }
        Ok(())
    }

    // --- the loop -------------------------------------------------------------------------

    /// Waits for the next thing and handles it.
    async fn pump(&mut self, ops: &mut Operator, deadline: Option<Instant>, lines: bool) -> Pumped {
        let tick_at = self.last_tick + TICK;
        let watch_abort = !self.abort_seen;
        let link = self.link_up;
        let wake = tokio::select! {
            biased;
            () = self.abort.wait(), if watch_abort => Wake::Abort,
            note = self.transport.next_notification(), if link => Wake::Note(note),
            line = ops.recv(), if lines => Wake::Line(line),
            () = tokio::time::sleep_until(tick_at) => Wake::Tick,
            () = tokio::time::sleep_until(deadline.unwrap_or(tick_at)), if deadline.is_some() => {
                Wake::Deadline
            }
        };
        match wake {
            Wake::Abort => {
                self.abort_seen = true;
                self.set_fatal(End::Interrupted);
                Pumped::Progress
            }
            Wake::Note(Ok(note)) => {
                self.on_notification(&note);
                self.flush().await;
                Pumped::Progress
            }
            Wake::Note(Err(TransportError::Disconnected)) => {
                self.on_link_lost("waiting for notifications");
                Pumped::Progress
            }
            Wake::Note(Err(e)) => {
                self.log.record(
                    "transport_error",
                    json!({ "while": "notifications", "error": e.to_string() }),
                );
                self.set_fatal(End::TransportError(e.to_string()));
                Pumped::Progress
            }
            Wake::Line(line) => Pumped::Line(line),
            Wake::Tick => {
                self.tick();
                self.flush().await;
                Pumped::Progress
            }
            Wake::Deadline => Pumped::Deadline,
        }
    }

    /// Pumps until `done`, the deadline, an operator line, or a fatal condition.
    ///
    /// An operator line cuts the wait short: typed interactively it is kept as the next
    /// command; typed during a script it ends the session. The end of input ends it too.
    async fn wait(
        &mut self,
        ops: &mut Operator,
        until: Instant,
        mut done: impl FnMut(&Self) -> bool,
    ) -> WaitEnd {
        loop {
            if self.fatal.is_some() {
                return WaitEnd::Fatal;
            }
            if done(self) {
                return WaitEnd::Done;
            }
            match self.pump(ops, Some(until), true).await {
                Pumped::Progress => {}
                Pumped::Deadline => return WaitEnd::Deadline,
                Pumped::Line(None) => {
                    self.set_fatal(End::EndOfInput);
                    return WaitEnd::Fatal;
                }
                Pumped::Line(Some(line)) => {
                    if ops.is_script() {
                        self.log.record("operator_line", json!({ "line": line }));
                        self.set_fatal(End::OperatorInterrupt);
                        return WaitEnd::Fatal;
                    }
                    self.say("(cut short by the new command)");
                    ops.pending.push_back(line);
                    return WaitEnd::Interrupted;
                }
            }
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let span = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        self.feed(Input::Session(Event::Elapsed(span)));
        if let Some(p) = self.in_flight
            && now.saturating_duration_since(p.sent_at) > self.settings.response_timeout
        {
            self.in_flight = None;
            self.log.record(
                "response_timeout",
                json!({ "source": p.source.key(), "op_code": format!("0x{:02x}", p.op) }),
            );
        }
        let moving = self
            .last_data
            .and_then(|d| d.instantaneous_speed)
            .is_some_and(|s| s > 0);
        let silent = now.saturating_duration_since(self.last_data_at);
        if self.watchdog_armed
            && self.link_up
            && (self.belt_active || moving)
            && silent >= self.settings.watchdog
        {
            let silent_ms = millis(silent);
            self.log
                .record("watchdog", json!({ "silent_ms": silent_ms }));
            self.loud(&format!(
                "WATCHDOG: no Treadmill Data for {} s while a target is active",
                secs(silent_ms)
            ));
            self.watchdog_armed = false;
            self.set_fatal(End::Watchdog { silent_ms });
        }
    }

    // --- controller -----------------------------------------------------------------------

    fn feed(&mut self, input: Input<'_>) {
        let effects = self.ctl.handle(input);
        for effect in effects {
            self.effect(effect);
        }
    }

    fn effect(&mut self, effect: Effect) {
        let debug = format!("{effect:?}");
        let name = variant(&debug).to_owned();
        let mut record = json!({ "effect": name });
        match &effect {
            Effect::Gatt(action) => {
                self.actions.push_back(action.clone());
                return;
            }
            // Logged with the notification it came from.
            Effect::Data(_) => return,
            Effect::Connected { capabilities, .. } => {
                self.capabilities = Some(*capabilities);
            }
            Effect::SpeedResolved(r) => record["speed"] = resolved_speed(r),
            Effect::InclineResolved(r) => record["incline"] = resolved_incline(r),
            Effect::Target(view) => {
                record["view"] = json!({
                    "speed_raw": view.speed.map(Speed::centi_kmh),
                    "speed_goal_raw": view.speed_goal.map(Speed::centi_kmh),
                    "incline_raw": view.incline.map(Incline::deci_percent),
                    "incline_goal_raw": view.incline_goal.map(Incline::deci_percent),
                });
            }
            Effect::Stopped => {
                self.stopped_seen = true;
                self.belt_active = false;
            }
            Effect::StopOnConsole => self.console_seen = true,
            Effect::MachineChanged(MachineChange::Stopped(_)) => self.belt_active = false,
            _ => {}
        }
        record["detail"] = Value::from(debug);
        if self.syncing {
            record["synthetic"] = Value::from(true);
        }
        self.log.record("effect", record);
        if let Some(text) = self.describe(&effect) {
            self.say(&text);
        }
    }

    /// The operator's line for an effect, if it needs one.
    fn describe(&self, effect: &Effect) -> Option<String> {
        let adjust = |a: Option<_>| a.map_or(String::new(), |a| format!(" ({a:?})"));
        Some(match effect {
            Effect::SpeedResolved(r) => format!(
                "speed: asked {} -> {} km/h{}",
                kmh(r.requested.centi_kmh()),
                kmh(r.target.centi_kmh()),
                adjust(r.adjustment)
            ),
            Effect::InclineResolved(r) => format!(
                "incline: asked {} -> {} %{}",
                pct(r.requested.deci_percent()),
                pct(r.target.deci_percent()),
                adjust(r.adjustment)
            ),
            Effect::NotWritten { intent, reason } => {
                format!("not written: {intent:?}: {reason:?}")
            }
            Effect::CommandFailed { command, outcome } => {
                format!("FAILED: {command:?}: {outcome:?}")
            }
            Effect::WaitingForBelt => {
                "speed waits: the belt is not running (start, or Start on the console)".to_owned()
            }
            Effect::Stopped => "machine confirmed Stop".to_owned(),
            Effect::StopOnConsole => {
                "!!! STOP THE BELT ON THE CONSOLE (or pull the safety key): the tool cannot \
                 stop it"
                    .to_owned()
            }
            Effect::StartOnConsole => "start the belt on the console".to_owned(),
            Effect::LevelFailed { incline, outcome } => format!(
                "deck not set level after the stop: incline {} not confirmed ({outcome:?})",
                incline.deci_percent()
            ),
            Effect::PauseHoldsTimerOnly => {
                "pause not available on the machine: the belt keeps moving".to_owned()
            }
            Effect::MachineChanged(change) if !self.syncing => {
                format!("machine changed: {change:?}")
            }
            Effect::ControlChanged(control) => format!("control: {control:?}"),
            Effect::Mode(mode) => format!("mode: {mode:?}"),
            Effect::Unusable(failure) => format!("device unusable: {failure:?}"),
            _ => return None,
        })
    }

    // --- GATT -----------------------------------------------------------------------------

    /// Performs the controller's GATT operations in order, feeding each result back.
    async fn flush(&mut self) {
        while let Some(action) = self.actions.pop_front() {
            if !self.link_up {
                self.log.record(
                    "action_dropped",
                    json!({ "action": format!("{action:?}"), "reason": "link lost" }),
                );
                continue;
            }
            self.perform(action).await;
        }
    }

    async fn perform(&mut self, action: Action) {
        match action {
            Action::Subscribe(c) => {
                let result = timed(self.transport.subscribe(c.uuid())).await;
                self.log.record(
                    "subscribe",
                    json!({
                        "characteristic": characteristic_name(c.uuid()),
                        "error": result.as_ref().err().map(ToString::to_string),
                    }),
                );
                let failure = result.as_ref().err().map(GattFailure::from);
                self.feed(Input::Session(Event::Subscribed {
                    characteristic: c,
                    result: failure.map_or(Ok(()), Err),
                }));
                if let Err(e) = result {
                    self.transport_failed("subscribe", &e);
                }
            }
            Action::Read(c) => {
                let result = timed(self.transport.read(c.uuid())).await;
                self.log.record(
                    "read",
                    json!({
                        "characteristic": characteristic_name(c.uuid()),
                        "hex": result.as_ref().ok().map(|v| names::hex(v)),
                        "error": result.as_ref().err().map(ToString::to_string),
                    }),
                );
                match &result {
                    Ok(value) => self.feed(Input::Session(Event::ReadDone {
                        characteristic: c,
                        result: Ok(value),
                    })),
                    Err(e) => self.feed(Input::Session(Event::ReadDone {
                        characteristic: c,
                        result: Err(GattFailure::from(e)),
                    })),
                }
                if let Err(e) = result {
                    self.transport_failed("read", &e);
                }
            }
            Action::Write { id, value } => {
                if let Err(reason) = self.write_allowed(&value) {
                    self.log.record(
                        "write_blocked",
                        json!({
                            "source": "controller",
                            "hex": names::hex(&value),
                            "decoded": Request::decode(&value).ok().map(|r| format!("{r:?}")),
                            "reason": reason,
                        }),
                    );
                    self.feed(Input::Session(Event::Written {
                        id,
                        result: Err(GattFailure::Other),
                    }));
                    return;
                }
                let op = value.first().copied().unwrap_or_default();
                self.log_write(Source::Controller, &value, None);
                if moves_belt(&value) {
                    self.belt_active = true;
                }
                self.in_flight = Some(Pending {
                    source: Source::Controller,
                    op,
                    sent_at: Instant::now(),
                });
                let result = timed(self.transport.write(CONTROL_POINT, &value)).await;
                if let Err(e) = &result {
                    self.in_flight = None;
                    self.log.record(
                        "write_error",
                        json!({ "source": "controller", "hex": names::hex(&value), "error": e.to_string() }),
                    );
                }
                let failure = result.as_ref().err().map(GattFailure::from);
                self.feed(Input::Session(Event::Written {
                    id,
                    result: failure.map_or(Ok(()), Err),
                }));
                if let Err(e) = result {
                    self.transport_failed("write", &e);
                }
            }
        }
    }

    /// A failed GATT operation: a lost link ends the session quietly on the link side; a
    /// backend failure ends it with the stop sequence. ATT errors and missing characteristics
    /// are answers of the machine, handled by the session, and logged only.
    fn transport_failed(&mut self, what: &str, error: &TransportError) {
        match error {
            TransportError::Disconnected => self.on_link_lost(what),
            TransportError::Backend(_) => {
                self.set_fatal(End::TransportError(format!("{what}: {error}")));
            }
            _ => {}
        }
    }

    fn log_write(&mut self, source: Source, bytes: &[u8], note: Option<&str>) {
        let decoded = Request::decode(bytes);
        self.log.record(
            "cp_write",
            json!({
                "source": source.key(),
                "hex": names::hex(bytes),
                "decoded": decoded.as_ref().ok().map(|r| format!("{r:?}")),
                "decode_error": decoded.as_ref().err().map(ToString::to_string),
                "note": note,
            }),
        );
    }

    /// The write guard. See the [module documentation](self).
    fn write_allowed(&self, bytes: &[u8]) -> Result<(), String> {
        match self.policy {
            Policy::Normal => Ok(()),
            Policy::RawBusy => Err("a raw command is waiting for its answer".to_owned()),
            Policy::Stopping => match Request::decode(bytes) {
                Ok(Request::StopOrPause(_)) => Ok(()),
                Ok(Request::SetTargetSpeed(v)) => {
                    let measured = self.last_data.and_then(|d| d.instantaneous_speed);
                    let known = self.ctl.view().speed.map(Speed::centi_kmh);
                    match measured.max(known) {
                        Some(now) if v <= now => Ok(()),
                        _ => Err("stopping: only a speed at or below the current one".to_owned()),
                    }
                }
                _ => Err("stopping: only Stop, Pause and lower speeds".to_owned()),
            },
        }
    }

    // --- incoming -------------------------------------------------------------------------

    fn on_notification(&mut self, note: &Notification) {
        let decoded = decode::notification(note.characteristic, &note.value);
        self.log.record(
            "notification",
            json!({
                "characteristic": characteristic_name(note.characteristic),
                "hex": names::hex(&note.value),
                "decoder": decoded.decoder,
                "decoded": decoded.value,
                "decode_error": decoded.error,
            }),
        );
        let characteristic = Characteristic::from_uuid(note.characteristic);
        match characteristic {
            Some(Characteristic::TreadmillData) => match TreadmillData::decode(&note.value) {
                Ok(data) => self.on_data(data),
                Err(e) => self.set_fatal(End::Unparseable(format!(
                    "Treadmill Data {}: {e}",
                    names::hex(&note.value)
                ))),
            },
            Some(Characteristic::ControlPoint) => self.on_response(&note.value),
            Some(Characteristic::Status) => {
                if let Err(e) = Status::decode(&note.value)
                    && !matches!(e, DecodeError::UnsupportedOpCode(_))
                {
                    self.set_fatal(End::Unparseable(format!(
                        "Fitness Machine Status {}: {e}",
                        names::hex(&note.value)
                    )));
                }
            }
            _ => {}
        }
        if let Some(characteristic) = characteristic {
            self.feed(Input::Session(Event::Notification {
                characteristic,
                value: &note.value,
            }));
        }
    }

    fn on_data(&mut self, data: TreadmillData) {
        let now = Instant::now();
        self.last_data = Some(data);
        self.last_data_at = now;
        self.data_seq = self.data_seq.wrapping_add(1);
        if let Some(speed) = data.instantaneous_speed {
            if self.samples.len() >= SAMPLE_LIMIT {
                self.samples.pop_front();
            }
            self.samples.push_back((now, speed));
        }
        if self.listening {
            let line = self.data_line(&data);
            self.say(&line);
        }
    }

    fn data_line(&self, data: &TreadmillData) -> String {
        let mut parts = vec![format!("t={} s", secs(self.log.now_ms()))];
        if let Some(v) = data.instantaneous_speed {
            parts.push(format!("speed {} km/h", kmh(v)));
        }
        if let Some(i) = data.inclination
            && i.inclination != SINT16_NOT_AVAILABLE
        {
            parts.push(format!("incline {} %", pct(i.inclination)));
        }
        if let Some(d) = data.total_distance {
            parts.push(format!("distance {} m", d.get()));
        }
        if let Some(t) = data.elapsed_time {
            parts.push(format!("elapsed {t} s"));
        }
        parts.join("  ")
    }

    fn on_response(&mut self, value: &[u8]) {
        let response = match Response::decode(value) {
            Ok(r) => r,
            Err(e) => {
                self.set_fatal(End::Unparseable(format!(
                    "control point indication {}: {e}",
                    names::hex(value)
                )));
                return;
            }
        };
        let now = Instant::now();
        let matched = self.in_flight.filter(|p| p.op == response.request_op_code);
        if matched.is_some() {
            self.in_flight = None;
        }
        let latency_ms = matched.map(|p| millis(now.saturating_duration_since(p.sent_at)));
        let result = u8::from(response.result);
        self.log.record(
            "cp_response",
            json!({
                "source": matched.map_or("unmatched", |p| p.source.key()),
                "hex": names::hex(value),
                "request_op_code": format!("0x{:02x}", response.request_op_code),
                "request": OpCode::try_from(response.request_op_code).ok().map(|o| format!("{o:?}")),
                "result_code": format!("0x{result:02x}"),
                "result": decode::result_name(response.result),
                "latency_ms": latency_ms,
            }),
        );
        self.responses.push(Seen {
            source: matched.map(|p| p.source),
            result,
            latency_ms,
        });
    }

    fn on_link_lost(&mut self, during: &str) {
        if !self.link_up {
            return;
        }
        self.link_up = false;
        self.in_flight = None;
        self.log.record("link_lost", json!({ "during": during }));
        self.loud("LINK LOST. Nothing more is sent and the tool does not reconnect.");
        self.loud("The belt may still be running: stop it on the console or pull the safety key.");
        self.feed(Input::Session(Event::LinkDown));
        self.set_fatal(End::LinkLost);
    }

    // --- the stop sequence ----------------------------------------------------------------

    /// Stops sending targets and runs the controller's stop: the machine's Stop if it has one,
    /// else a ramp to the machine minimum and a request to stop on the console.
    async fn shutdown(&mut self, ops: &mut Operator) -> StopOutcome {
        self.watchdog_armed = false;
        self.listening = false;
        let outcome = self.stop_sequence(ops).await;
        self.log
            .record("stop_sequence", json!({ "outcome": outcome.key() }));
        match outcome {
            StopOutcome::MachineStopConfirmed => self.say("stop sequence: machine confirmed Stop"),
            StopOutcome::StopOnConsole | StopOutcome::TimedOut => self.loud(
                "stop sequence could not confirm the belt stopped: STOP IT ON THE CONSOLE \
                 or pull the safety key",
            ),
            StopOutcome::LinkLost => {
                self.loud("link lost: nothing was sent. Stop the belt on the console.");
            }
            StopOutcome::NotConnected => {
                self.say("stop sequence skipped: the connect sequence never finished");
            }
        }
        outcome
    }

    async fn stop_sequence(&mut self, ops: &mut Operator) -> StopOutcome {
        if !self.link_up {
            return StopOutcome::LinkLost;
        }
        if self.ctl.session_state() != SessionState::Ready {
            return StopOutcome::NotConnected;
        }
        self.policy = Policy::Stopping;
        self.stopped_seen = false;
        self.console_seen = false;
        self.feed(Input::Intent(Intent::StopNow));
        self.flush().await;
        let until = Instant::now() + STOP_TIMEOUT;
        loop {
            if !self.link_up {
                return StopOutcome::LinkLost;
            }
            if self.stopped_seen {
                return StopOutcome::MachineStopConfirmed;
            }
            if self.console_seen && self.ctl.view().speed_goal.is_none() && self.in_flight.is_none()
            {
                return StopOutcome::StopOnConsole;
            }
            if let Pumped::Deadline = self.pump(ops, Some(until), false).await {
                return StopOutcome::TimedOut;
            }
        }
    }
}

/// Whether a response result code is Success.
fn success(result: u8) -> bool {
    result == u8::from(ResultCode::Success)
}
