//! "Check my treadmill" (feature `machine-check`): the state of a check, its optional control
//! test, and the report file. No Slint, no clock, no I/O, and no way to the belt.
//!
//! # The read-only check
//!
//! The driver connects the device on a link of its own and runs the scanner's read-only
//! inspection (`fennecpace_scan::inspect::inspect_read_only`): GATT table, every readable
//! value, then listening for [`LISTEN`]. Nothing is written to the machine. The model only
//! follows the stages for the progress display and keeps the result.
//!
//! # The control test
//!
//! A second, explicit step: it moves the belt. This module holds the *script* only: which step
//! is due, what it waits for, and what it recorded. It cannot send anything. It hands the model
//! an [`Ask`]; the model passes each one to the belt controller as the same intent a run screen
//! control sends, during an ordinary free run, so the caps, the ramp, the write gate and Stop
//! apply exactly as in any run. What comes back reaches the script as [`BeltEvent`]s and as the
//! [`Belt`] snapshot.
//!
//! The sequence: start the belt, speed to the machine minimum, a small step up and back, one
//! incline step up and back (if the machine takes incline targets), stop. Any failed command,
//! timeout, lost link or Stop from the user ends the test with a stop.
//!
//! # The report
//!
//! [`Check::export`] builds the file: the scanner's report plus the key `app` (verdict, the
//! control test with its steps and packets). The Bluetooth address is removed first
//! (`fennecpace_scan::privacy`). Each packet log is bounded by
//! `fennecpace_scan::inspect::PACKET_LOG_LIMIT`.

use std::time::Duration;

use fennecpace_core::units::{Incline, Speed};
use fennecpace_ftms::session::CommandOutcome;
use fennecpace_scan::inspect::{PACKET_LOG_LIMIT, PacketLog, Stage as InspectStage};
use fennecpace_scan::privacy;
use fennecpace_scan::report::{AppReport, AppSection, ControlTest, Report, TestStep};
use fennecpace_scan::sim::Profile;
use fennecpace_scan::verdict::{Assessment, Facts, Verdict, after_test, assess, ended_words};

use super::fields::{incline_label, speed_label};
use super::types::{DeviceId, Units};
use super::view::{CheckStage, CheckVerdict, CheckView, Fact, StepMark, TestRow, int};

/// How long the read-only check listens for live data.
pub const LISTEN: Duration = Duration::from_secs(20);

/// Longest wait for the belt to run after the start was asked for (the user may have to press
/// Start on the console).
pub const START_BUDGET: Duration = Duration::from_secs(60);

/// Longest wait for the machine to accept a target, ramp included.
pub const ACCEPT_BUDGET: Duration = Duration::from_secs(20);

/// Longest wait for the measured speed to get to an accepted target.
pub const SPEED_SETTLE: Duration = Duration::from_secs(10);

/// Longest wait for the measured incline to get to an accepted target.
pub const INCLINE_SETTLE: Duration = Duration::from_secs(20);

/// Longest wait for the device to connect and grant control before the test.
pub const CONNECT_BUDGET: Duration = Duration::from_secs(60);

/// A target is taken as accepted no earlier than this after it was asked for, so that the
/// target shown from before the request is not mistaken for the answer.
const ACCEPT_DELAY: Duration = Duration::from_millis(300);

/// The speed step of the test, 0.01 km/h: 0.5 km/h, or one machine increment if that is more.
const SPEED_STEP: i32 = 50;

/// The incline step of the test, 0.1 %: 1.0 %, or one machine increment if that is more.
const INCLINE_STEP: i32 = 10;

/// How close the measured speed must come to the target, 0.01 km/h.
const SPEED_TOLERANCE: i32 = 20;

/// How close the measured incline must come to the target, 0.1 %.
const INCLINE_TOLERANCE: i32 = 2;

/// The result of the read-only check, from the driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckDone {
    /// The report in the scanner's format.
    pub report: Report,
    /// The key facts.
    pub facts: Facts,
    /// Packets of the listen phase beyond the log's bound.
    pub packets_dropped: usize,
}

/// What the script wants done. The model turns each into the belt controller intent of the
/// same name; nothing else in the app acts on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// Start the belt.
    Start,
    /// Go to this speed, 0.01 km/h.
    Speed(i32),
    /// Go to this incline, 0.1 %.
    Incline(i32),
    /// Stop, as the Stop button does.
    Stop,
}

/// What a step acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Starting the belt.
    Start,
    /// A speed target.
    Speed,
    /// An incline target.
    Incline,
    /// Stopping the belt.
    Stop,
}

/// What the belt controller said, as far as the script needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeltEvent {
    /// A target request was taken up and will be sent as this value.
    Resolved {
        /// Speed or incline.
        kind: Kind,
        /// The value after caps and machine range, in the axis unit.
        sent: i32,
    },
    /// The machine did not confirm a command.
    Failed {
        /// What the command was.
        kind: Kind,
        /// The result, as in the report (`"operation_failed"`, `"timeout"`, ...).
        response: &'static str,
    },
    /// A request led to no write.
    NotSent {
        /// What was asked.
        kind: Kind,
        /// Why, in plain words.
        why: String,
    },
    /// The app cannot start this belt; the user has to, on the console.
    StartOnConsole,
    /// The app cannot stop this belt; the user has to, on the console.
    StopOnConsole,
    /// The machine confirmed the stop.
    Stopped,
    /// The app worked around something the machine did; what, in plain words.
    Adapted(&'static str),
}

/// The belt as the model sees it now. Speeds in 0.01 km/h, inclines in 0.1 %.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Belt {
    /// The link is up, the session ready and the write gate open.
    pub link_ok: bool,
    /// The app holds control.
    pub in_control: bool,
    /// Control is missing and being asked for.
    pub asking_control: bool,
    /// The connect of the device failed or was given up.
    pub link_idle: bool,
    /// The belt runs.
    pub running: bool,
    /// Measured speed.
    pub speed: Option<i32>,
    /// Measured incline.
    pub incline: Option<i32>,
    /// The speed target the machine holds.
    pub target_speed: Option<i32>,
    /// A speed target is still on its way.
    pub speed_pending: bool,
    /// The incline target the machine holds.
    pub target_incline: Option<i32>,
    /// An incline target is still on its way.
    pub incline_pending: bool,
    /// A run is open.
    pub run_open: bool,
}

/// The values one axis can be sent now: caps and machine range applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// Lowest writable value.
    pub low: i32,
    /// Highest writable value.
    pub high: i32,
    /// The machine's increment.
    pub step: i32,
}

/// What the test will do, fixed when the confirmation is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Plan {
    /// Speed targets can be written, within these bounds.
    pub speed: Option<Bounds>,
    /// Incline targets can be written, within these bounds.
    pub incline: Option<Bounds>,
}

impl Plan {
    /// The speed of the "up" step: one test step above the lowest, kept inside the bounds.
    fn speed_up(&self) -> Option<i32> {
        self.speed
            .map(|b| (b.low + bump(SPEED_STEP, b.step)).min(b.high))
    }
}

/// `wanted` rounded up to a whole number of `step`s; at least one step.
fn bump(wanted: i32, step: i32) -> i32 {
    let step = step.max(1);
    step.saturating_mul((wanted.saturating_add(step - 1) / step).max(1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Move {
    Start,
    SpeedMinimum,
    SpeedUp,
    SpeedBack,
    InclineUp,
    InclineBack,
    Stop,
}

impl Move {
    const fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::SpeedMinimum => "speed_minimum",
            Self::SpeedUp => "speed_up",
            Self::SpeedBack => "speed_back",
            Self::InclineUp => "incline_up",
            Self::InclineBack => "incline_back",
            Self::Stop => "stop",
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Start => "Start the belt",
            Self::SpeedMinimum => "Lowest speed",
            Self::SpeedUp => "Speed up a little",
            Self::SpeedBack => "Speed back down",
            Self::InclineUp => "Incline one step",
            Self::InclineBack => "Incline back",
            Self::Stop => "Stop the belt",
        }
    }

    const fn kind(self) -> Kind {
        match self {
            Self::Start => Kind::Start,
            Self::SpeedMinimum | Self::SpeedUp | Self::SpeedBack => Kind::Speed,
            Self::InclineUp | Self::InclineBack => Kind::Incline,
            Self::Stop => Kind::Stop,
        }
    }

    const fn unit(self) -> Option<&'static str> {
        match self.kind() {
            Kind::Speed => Some("0.01 km/h"),
            Kind::Incline => Some("0.1 %"),
            Kind::Start | Kind::Stop => None,
        }
    }
}

/// The step in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Current {
    action: Move,
    began: Duration,
    asked: Option<i32>,
    sent: Option<i32>,
    response: Option<&'static str>,
    accepted_at: Option<Duration>,
    note: Option<String>,
    /// What the app worked around during the step, each once.
    adapted: Vec<&'static str>,
}

/// The running control test: what is due, what it waits for, what it recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Script {
    plan: Plan,
    actions: Vec<Move>,
    at: usize,
    clock: Duration,
    log: PacketLog,
    steps: Vec<TestStep>,
    current: Option<Current>,
    incline_base: Option<i32>,
    /// Why the test is ending early; the stop is under way.
    ending: Option<&'static str>,
    /// A Stop was asked for, by the script or by the user.
    stop_asked: bool,
    machine_stopped: bool,
    stop_on_console: bool,
    start_on_console: bool,
    /// The last belt snapshot, for the display.
    belt: Belt,
}

impl Script {
    fn new(plan: Plan) -> Self {
        let mut actions = vec![Move::Start];
        if plan.speed.is_some() {
            actions.extend([Move::SpeedMinimum, Move::SpeedUp, Move::SpeedBack]);
        }
        if plan.incline.is_some() {
            actions.extend([Move::InclineUp, Move::InclineBack]);
        }
        actions.push(Move::Stop);
        Self {
            plan,
            actions,
            at: 0,
            clock: Duration::ZERO,
            log: PacketLog::new(PACKET_LOG_LIMIT),
            steps: Vec::new(),
            current: None,
            incline_base: None,
            ending: None,
            stop_asked: false,
            machine_stopped: false,
            stop_on_console: false,
            start_on_console: false,
            belt: Belt::default(),
        }
    }

    fn ms(&self) -> u64 {
        u64::try_from(self.clock.as_millis()).unwrap_or(u64::MAX)
    }

    fn measured(&self, kind: Kind) -> Option<i32> {
        match kind {
            Kind::Incline => self.belt.incline,
            Kind::Start | Kind::Speed | Kind::Stop => self.belt.speed,
        }
    }

    /// Closes the step in progress with this response.
    fn close(&mut self, response: &'static str, reached: Option<bool>, note: Option<String>) {
        let Some(current) = self.current.take() else {
            return;
        };
        let notes: Vec<String> = note
            .or(current.note)
            .into_iter()
            .chain(current.adapted.iter().map(|&text| text.to_owned()))
            .collect();
        let began = u64::try_from(current.began.as_millis()).unwrap_or(u64::MAX);
        self.steps.push(TestStep {
            action: current.action.name(),
            t_ms: began,
            duration_ms: self.ms().saturating_sub(began),
            asked_raw: current.asked,
            sent_raw: current.sent,
            unit: current.action.unit(),
            response,
            measured_raw: self.measured(current.action.kind()),
            reached,
            note: (!notes.is_empty()).then(|| notes.join(" ")),
        });
    }

    fn open(&mut self, action: Move, asked: Option<i32>) {
        self.current = Some(Current {
            action,
            began: self.clock,
            asked,
            sent: None,
            response: None,
            accepted_at: None,
            note: None,
            adapted: Vec::new(),
        });
    }

    /// Ends the test early: the step in progress is closed and the belt is stopped. Returns
    /// the Stop to ask for, unless one is under way.
    fn fail(&mut self, reason: &'static str, response: &'static str, note: String) -> Option<Ask> {
        if self.ending.is_none() {
            self.ending = Some(reason);
        }
        let stopping = self
            .current
            .as_ref()
            .is_some_and(|c| c.action == Move::Stop);
        if stopping {
            return None;
        }
        self.close(response, None, Some(note));
        self.open(Move::Stop, None);
        if self.stop_asked {
            None
        } else {
            self.stop_asked = true;
            Some(Ask::Stop)
        }
    }

    /// The model's Stop ran (the Stop button, or the script's own Stop).
    fn stop_seen(&mut self) {
        if self.stop_asked {
            return;
        }
        // The user held Stop: the model is already stopping the belt.
        self.stop_asked = true;
        let _none = self.fail(
            "user_stop",
            "interrupted",
            "Stop was held on the screen.".to_owned(),
        );
    }

    fn event(&mut self, event: &BeltEvent) {
        match event {
            BeltEvent::Stopped => self.machine_stopped = true,
            BeltEvent::Adapted(what) => {
                if let Some(current) = &mut self.current
                    && !current.adapted.contains(what)
                {
                    current.adapted.push(what);
                }
            }
            // The same is said while the link is down ("nothing can be sent now"); only with
            // the link up does it mean that the machine takes no Stop from the app.
            BeltEvent::StopOnConsole => self.stop_on_console |= self.belt.link_ok,
            BeltEvent::StartOnConsole => {
                self.start_on_console = true;
                if let Some(current) = &mut self.current
                    && current.action == Move::Start
                    && current.response.is_none()
                {
                    current.response = Some("console");
                }
            }
            BeltEvent::Resolved { kind, sent } => {
                if let Some(current) = &mut self.current
                    && current.action.kind() == *kind
                {
                    current.sent = Some(*sent);
                }
            }
            BeltEvent::Failed { kind, response } => {
                if let Some(current) = &mut self.current
                    && current.action.kind() == *kind
                {
                    current.response = Some(response);
                    if *kind == Kind::Start {
                        // The machine takes no Start from the app: the user presses it.
                        self.start_on_console = true;
                    }
                }
            }
            BeltEvent::NotSent { kind, why } => {
                if let Some(current) = &mut self.current
                    && current.action.kind() == *kind
                    && current.response.is_none()
                {
                    current.response = Some("not_sent");
                    current.note = Some(why.clone());
                }
            }
        }
    }

    /// Whether the run that carried the test is over, and with it the test.
    fn finished(&self) -> bool {
        self.at >= self.actions.len() && self.current.is_none()
    }

    /// The run closed: the stop step, if one is open, ends here.
    fn run_closed(&mut self) {
        if let Some(current) = &self.current {
            if current.action == Move::Stop {
                let response = match current.response {
                    Some(failed) => failed,
                    None if self.machine_stopped => "accepted",
                    None if self.stop_on_console => "console",
                    None => "not_sent",
                };
                let note = (response == "not_sent")
                    .then(|| "The run ended without a Stop being confirmed.".to_owned());
                self.close(response, None, note);
            } else {
                self.close(
                    "interrupted",
                    None,
                    Some("The run was ended before this step finished.".to_owned()),
                );
                if self.ending.is_none() {
                    self.ending = Some("interrupted");
                }
            }
        } else if self.at < self.actions.len() && self.ending.is_none() {
            self.ending = Some("interrupted");
        }
        self.at = self.actions.len();
    }

    /// Moves the script on. Returns what to ask the belt controller for, if anything.
    fn poll(&mut self, belt: &Belt) -> Option<Ask> {
        self.belt = *belt;
        if self.finished() {
            return None;
        }
        if !belt.run_open {
            self.run_closed();
            return None;
        }
        let stopping = self
            .current
            .as_ref()
            .is_some_and(|c| c.action == Move::Stop);
        if !stopping && !belt.link_ok {
            return self.fail(
                "link_lost",
                "interrupted",
                "The link to the treadmill dropped.".to_owned(),
            );
        }
        if stopping {
            // The run's own stop sequence decides when the belt stands; the script waits.
            return None;
        }
        if !belt.in_control && !belt.asking_control {
            return self.fail(
                "control_lost",
                "control_lost",
                "The treadmill took control away from the app.".to_owned(),
            );
        }
        if self.current.is_none() {
            return self.begin(belt);
        }
        self.progress(belt)
    }

    /// Begins the step at `self.at`.
    fn begin(&mut self, belt: &Belt) -> Option<Ask> {
        loop {
            let action = *self.actions.get(self.at)?;
            match action {
                Move::Start => {
                    self.open(action, None);
                    if belt.running {
                        self.close(
                            "skipped",
                            None,
                            Some("The belt was already running.".to_owned()),
                        );
                        self.at += 1;
                        continue;
                    }
                    return Some(Ask::Start);
                }
                Move::SpeedMinimum | Move::SpeedBack => {
                    let low = self.plan.speed?.low;
                    self.open(action, Some(low));
                    return Some(Ask::Speed(low));
                }
                Move::SpeedUp => {
                    let bounds = self.plan.speed?;
                    let up = self.plan.speed_up()?;
                    self.open(action, Some(up));
                    if up <= bounds.low {
                        self.close(
                            "skipped",
                            None,
                            Some("No room between the lowest speed and your limit.".to_owned()),
                        );
                        self.at += 1;
                        continue;
                    }
                    return Some(Ask::Speed(up));
                }
                Move::InclineUp => {
                    let bounds = self.plan.incline?;
                    let base = belt
                        .target_incline
                        .or(belt.incline)
                        .unwrap_or(bounds.low)
                        .clamp(bounds.low, bounds.high);
                    self.incline_base = Some(base);
                    let step = bump(INCLINE_STEP, bounds.step);
                    // Up if there is room, else down and back.
                    let to = if base + step <= bounds.high {
                        base + step
                    } else {
                        base - step
                    };
                    self.open(action, Some(to));
                    if to < bounds.low {
                        self.close(
                            "skipped",
                            None,
                            Some("No room for an incline step inside your limit.".to_owned()),
                        );
                        self.at += 1;
                        continue;
                    }
                    return Some(Ask::Incline(to));
                }
                Move::InclineBack => {
                    let base = self.incline_base?;
                    self.open(action, Some(base));
                    let moved = self
                        .steps
                        .last()
                        .is_some_and(|s| s.action == "incline_up" && s.response == "accepted");
                    if !moved {
                        self.close(
                            "skipped",
                            None,
                            Some("The incline was not changed.".to_owned()),
                        );
                        self.at += 1;
                        continue;
                    }
                    return Some(Ask::Incline(base));
                }
                Move::Stop => {
                    self.open(action, None);
                    self.stop_asked = true;
                    return Some(Ask::Stop);
                }
            }
        }
    }

    /// Looks at the step in progress.
    fn progress(&mut self, belt: &Belt) -> Option<Ask> {
        let current = self.current.clone()?;
        let age = self.clock.saturating_sub(current.began);
        match current.action.kind() {
            Kind::Start => {
                if belt.running {
                    let response = current.response.unwrap_or("accepted");
                    self.close(response, Some(true), None);
                    self.at += 1;
                    return None;
                }
                if age >= START_BUDGET {
                    let response = current.response.unwrap_or("timeout");
                    return self.fail("timeout", response, "The belt did not start.".to_owned());
                }
                None
            }
            Kind::Speed | Kind::Incline => {
                let speed = current.action.kind() == Kind::Speed;
                if let Some(failed) = current.response.filter(|r| *r != "accepted") {
                    let note = current
                        .note
                        .clone()
                        .unwrap_or_else(|| "The treadmill did not take the target.".to_owned());
                    let reason = if failed == "timeout" {
                        "timeout"
                    } else {
                        "step_failed"
                    };
                    return self.fail(reason, failed, note);
                }
                if speed && !belt.running && current.accepted_at.is_none() {
                    return self.fail(
                        "step_failed",
                        "not_sent",
                        "The belt stopped during the test.".to_owned(),
                    );
                }
                let (target, pending, measured, tolerance, settle) = if speed {
                    (
                        belt.target_speed,
                        belt.speed_pending,
                        belt.speed,
                        SPEED_TOLERANCE,
                        SPEED_SETTLE,
                    )
                } else {
                    (
                        belt.target_incline,
                        belt.incline_pending,
                        belt.incline,
                        INCLINE_TOLERANCE,
                        INCLINE_SETTLE,
                    )
                };
                let Some(accepted_at) = current.accepted_at else {
                    if age >= ACCEPT_DELAY
                        && current.sent.is_some()
                        && target == current.sent
                        && !pending
                    {
                        if let Some(c) = &mut self.current {
                            c.accepted_at = Some(self.clock);
                            c.response = Some("accepted");
                        }
                    } else if age >= ACCEPT_BUDGET {
                        return self.fail(
                            "timeout",
                            "timeout",
                            "The treadmill did not confirm the target in time.".to_owned(),
                        );
                    }
                    return None;
                };
                let near = matches!(
                    (measured, current.sent),
                    (Some(m), Some(s)) if (m - s).abs() <= tolerance
                );
                if near {
                    self.close("accepted", Some(true), None);
                    self.at += 1;
                } else if self.clock.saturating_sub(accepted_at) >= settle {
                    self.close(
                        "accepted",
                        Some(false),
                        Some(
                            "The treadmill accepted the target but did not report reaching it."
                                .to_owned(),
                        ),
                    );
                    self.at += 1;
                }
                None
            }
            Kind::Stop => None,
        }
    }

    fn outcome(&self, kind: Kind, probe: &str) -> &'static str {
        let planned = self.actions.iter().any(|a| a.kind() == kind);
        if !planned {
            return "not_supported";
        }
        let of_kind: Vec<&TestStep> = self
            .steps
            .iter()
            .filter(|s| {
                self.actions
                    .iter()
                    .any(|a| a.name() == s.action && a.kind() == kind)
            })
            .collect();
        let failed = of_kind.iter().any(|s| {
            !matches!(s.response, "accepted" | "skipped" | "interrupted")
                || s.reached == Some(false)
        });
        if failed {
            return "failed";
        }
        let worked = of_kind
            .iter()
            .any(|s| s.action == probe && s.response == "accepted" && s.reached == Some(true));
        if worked { "worked" } else { "not_tested" }
    }

    fn stop_outcome(&self) -> &'static str {
        match self.steps.iter().find(|s| s.action == "stop") {
            None => "not_tested",
            Some(step) => match step.response {
                "accepted" => "worked",
                // Without control nothing shows whether the machine has a Stop for the app.
                "console" if self.ending == Some("control_lost") => "not_tested",
                "console" | "op_code_not_supported" => "not_supported",
                _ => "failed",
            },
        }
    }

    fn record(&self) -> ControlTest {
        ControlTest {
            ended_by: self.ending.unwrap_or("completed"),
            speed_control: self.outcome(Kind::Speed, "speed_up"),
            incline_control: self.outcome(Kind::Incline, "incline_up"),
            stop: self.stop_outcome(),
            steps: self.steps.clone(),
            packet_limit: self.log.limit(),
            packets_dropped: self.log.dropped(),
            packets: self.log.packets().to_vec(),
        }
    }
}

/// The name of a command result in the report.
#[must_use]
pub const fn response_name(outcome: CommandOutcome) -> &'static str {
    match outcome {
        CommandOutcome::Success => "accepted",
        CommandOutcome::OpCodeNotSupported => "op_code_not_supported",
        CommandOutcome::InvalidParameter => "invalid_parameter",
        CommandOutcome::OperationFailed => "operation_failed",
        CommandOutcome::ControlNotPermitted => "control_not_permitted",
        CommandOutcome::UnknownResult(_) => "unknown_result",
        CommandOutcome::Timeout => "timeout",
        CommandOutcome::LinkLost => "link_lost",
        CommandOutcome::AttError(_) | CommandOutcome::WriteFailed => "write_failed",
        CommandOutcome::Superseded | CommandOutcome::Cancelled | CommandOutcome::Overtaken => {
            "interrupted"
        }
        CommandOutcome::ControlLost => "control_lost",
    }
}

/// A control test that ended before its first step.
fn unstarted(ended_by: &'static str) -> ControlTest {
    ControlTest {
        ended_by,
        speed_control: "not_tested",
        incline_control: "not_tested",
        stop: "not_tested",
        steps: Vec::new(),
        packet_limit: PACKET_LOG_LIMIT,
        packets_dropped: 0,
        packets: Vec::new(),
    }
}

/// Where the control test is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Test {
    /// Not asked for.
    Idle,
    /// The device is being connected as for a run.
    Connecting { waited: Duration },
    /// Connected and in control: the confirmation is on screen. Nothing was sent.
    Confirm(Plan),
    /// The belt is under test.
    Running(Box<Script>),
    /// Over; the record is kept for the result and the report.
    Done(Box<ControlTest>),
}

/// Where the read-only check is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Closed,
    Connecting,
    Reading,
    Listening { elapsed: Duration },
    Failed(String),
    Result(Box<CheckDone>, Assessment),
}

/// Where the report file is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Export {
    #[default]
    No,
    Writing,
    Done(String),
    Failed(String),
}

/// What the model has to do after an intent or a poll of the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wish {
    /// Run the read-only check of this device (close the app's own link to it first).
    StartCheck(DeviceId),
    /// Give up the running check.
    CancelCheck,
    /// Connect this device as for a run, for the control test.
    Connect(DeviceId),
    /// Close the link the control test opened.
    Disconnect(DeviceId),
    /// Open the run that carries the control test.
    OpenRun,
    /// Hand this to the belt controller.
    Belt(Ask),
    /// Write this file where the user finds it.
    Export {
        /// File name without directory.
        file_name: String,
        /// The file's text.
        contents: String,
    },
    /// Use this simulator profile from now on.
    SimProfile(Profile),
}

/// The check: one at a time. See the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    phase: Phase,
    device: Option<DeviceId>,
    name: String,
    profile: Profile,
    test: Test,
    export: Export,
}

impl Default for Check {
    fn default() -> Self {
        Self {
            phase: Phase::Closed,
            device: None,
            name: String::new(),
            profile: Profile::FullControl,
            test: Test::Idle,
            export: Export::No,
        }
    }
}

impl Check {
    /// The check screen is open (running, failed or showing a result).
    #[must_use]
    pub const fn is_open(&self) -> bool {
        !matches!(self.phase, Phase::Closed)
    }

    /// The read-only check is running on a link of its own.
    #[must_use]
    pub const fn is_checking(&self) -> bool {
        matches!(
            self.phase,
            Phase::Connecting | Phase::Reading | Phase::Listening { .. }
        )
    }

    /// The control test has the belt: its run is open.
    #[must_use]
    pub const fn is_testing(&self) -> bool {
        matches!(self.test, Test::Running(_))
    }

    /// The control test is connecting or waiting for its confirmation.
    #[must_use]
    pub const fn is_preparing_test(&self) -> bool {
        matches!(self.test, Test::Connecting { .. } | Test::Confirm(_))
    }

    /// The simulator profile checks and connects use.
    #[must_use]
    pub const fn profile(&self) -> Profile {
        self.profile
    }

    /// The device under check.
    #[must_use]
    pub const fn device(&self) -> Option<&DeviceId> {
        self.device.as_ref()
    }

    /// The finished control test, if any.
    #[must_use]
    pub fn control_test(&self) -> Option<&ControlTest> {
        match &self.test {
            Test::Done(record) => Some(record),
            Test::Idle | Test::Connecting { .. } | Test::Confirm(_) | Test::Running(_) => None,
        }
    }

    // --- the read-only check ----------------------------------------------------------------

    /// Opens the check of `device`, shown as `name`. Refused while a check is open.
    pub fn start(&mut self, device: DeviceId, name: String) -> Option<Wish> {
        if self.is_open() {
            return None;
        }
        self.phase = Phase::Connecting;
        self.device = Some(device.clone());
        self.name = name;
        self.test = Test::Idle;
        self.export = Export::No;
        Some(Wish::StartCheck(device))
    }

    /// The driver's inspection reached this stage. Outdated stages are ignored.
    pub fn stage(&mut self, stage: InspectStage) {
        if !self.is_checking() {
            return;
        }
        match stage {
            InspectStage::Reading => self.phase = Phase::Reading,
            InspectStage::Listening => {
                self.phase = Phase::Listening {
                    elapsed: Duration::ZERO,
                }
            }
            InspectStage::Closing => {}
        }
    }

    /// The inspection is over.
    pub fn done(&mut self, done: CheckDone) {
        if !self.is_checking() {
            return;
        }
        let assessment = assess(&done.facts);
        self.phase = Phase::Result(Box::new(done), assessment);
    }

    /// The check could not run (no connection).
    pub fn failed(&mut self, reason: String) {
        if self.is_checking() {
            self.phase = Phase::Failed(reason);
        }
    }

    /// Cancel while the check runs.
    pub fn cancel(&mut self) -> Option<Wish> {
        if !self.is_checking() {
            return None;
        }
        *self = Self {
            profile: self.profile,
            ..Self::default()
        };
        Some(Wish::CancelCheck)
    }

    /// Leaves the check screen. Not while the control test has the belt.
    pub fn close(&mut self) -> Vec<Wish> {
        if self.is_testing() {
            return Vec::new();
        }
        let mut wishes = Vec::new();
        if self.is_checking() {
            wishes.push(Wish::CancelCheck);
        }
        if self.is_preparing_test()
            && let Some(device) = self.device.clone()
        {
            wishes.push(Wish::Disconnect(device));
        }
        *self = Self {
            profile: self.profile,
            ..Self::default()
        };
        wishes
    }

    /// Picks the simulator profile by its index in [`Profile::ALL`]. Only while nothing is
    /// open.
    pub fn set_profile(&mut self, index: i32) -> Option<Wish> {
        if self.is_open() {
            return None;
        }
        let profile = *usize::try_from(index)
            .ok()
            .and_then(|i| Profile::ALL.get(i))?;
        if profile == self.profile {
            return None;
        }
        self.profile = profile;
        Some(Wish::SimProfile(profile))
    }

    // --- the control test -------------------------------------------------------------------

    /// Whether the result allows a control test: an FTMS treadmill with a control point.
    #[must_use]
    pub fn can_test(&self) -> bool {
        matches!(&self.phase, Phase::Result(_, a) if a.verdict == Verdict::ShouldWork)
            && matches!(self.test, Test::Idle | Test::Done(_))
    }

    /// "Test control" was pressed: connect the device as for a run.
    pub fn request_test(&mut self) -> Option<Wish> {
        if !self.can_test() {
            return None;
        }
        let device = self.device.clone()?;
        self.test = Test::Connecting {
            waited: Duration::ZERO,
        };
        Some(Wish::Connect(device))
    }

    /// The confirmation was declined, or connecting was given up.
    pub fn cancel_test(&mut self) -> Option<Wish> {
        if !self.is_preparing_test() {
            return None;
        }
        self.test = Test::Idle;
        self.device.clone().map(Wish::Disconnect)
    }

    /// The user confirmed that the belt may move.
    pub fn confirm_test(&mut self) -> Option<Wish> {
        let Test::Confirm(plan) = self.test else {
            return None;
        };
        self.test = Test::Running(Box::new(Script::new(plan)));
        Some(Wish::OpenRun)
    }

    /// The model's Stop ran.
    pub fn stop_seen(&mut self) {
        if let Test::Running(script) = &mut self.test {
            script.stop_seen();
        }
    }

    /// Something the belt controller said.
    pub fn belt_event(&mut self, event: &BeltEvent) {
        if let Test::Running(script) = &mut self.test {
            script.event(event);
        }
    }

    /// A notification or indication arrived on the treadmill link.
    pub fn packet(&mut self, characteristic: u128, value: &[u8]) {
        if let Test::Running(script) = &mut self.test {
            let t_ms = script.ms();
            script.log.push(t_ms, "control", characteristic, value);
        }
    }

    /// Time passed.
    pub fn tick(&mut self, elapsed: Duration) {
        if let Phase::Listening { elapsed: listened } = &mut self.phase {
            *listened = listened.saturating_add(elapsed);
        }
        match &mut self.test {
            Test::Connecting { waited } => *waited = waited.saturating_add(elapsed),
            Test::Running(script) => script.clock = script.clock.saturating_add(elapsed),
            Test::Idle | Test::Confirm(_) | Test::Done(_) => {}
        }
    }

    /// Moves the control test on, given the belt now and what could be written. Call after
    /// every input.
    pub fn poll(&mut self, belt: &Belt, plan: Plan) -> Vec<Wish> {
        let mut wishes = Vec::new();
        let device = self.device.clone();
        let disconnect = |wishes: &mut Vec<Wish>| {
            if let Some(device) = device.clone() {
                wishes.push(Wish::Disconnect(device));
            }
        };
        match &mut self.test {
            Test::Idle | Test::Done(_) => {}
            Test::Connecting { waited } => {
                if belt.link_ok && belt.in_control {
                    self.test = Test::Confirm(plan);
                } else if belt.link_idle {
                    self.test = Test::Done(Box::new(unstarted("could_not_connect")));
                } else if belt.link_ok && !belt.asking_control {
                    // Ready, but the machine did not grant control.
                    self.test = Test::Done(Box::new(unstarted("no_control")));
                    disconnect(&mut wishes);
                } else if *waited >= CONNECT_BUDGET {
                    self.test = Test::Done(Box::new(unstarted("could_not_connect")));
                    disconnect(&mut wishes);
                }
            }
            Test::Confirm(shown) => {
                if !belt.link_ok || !(belt.in_control || belt.asking_control) {
                    // The link or the control went away while the question was open.
                    self.test = Test::Done(Box::new(unstarted("could_not_connect")));
                    disconnect(&mut wishes);
                } else {
                    *shown = plan;
                }
            }
            Test::Running(script) => {
                if let Some(ask) = script.poll(belt) {
                    wishes.push(Wish::Belt(ask));
                }
                if script.finished() {
                    // The link stays as after any run: a Stop that is still waiting for a
                    // dropped link can be carried out when it is back.
                    self.test = Test::Done(Box::new(script.record()));
                }
            }
        }
        wishes
    }

    // --- the report -------------------------------------------------------------------------

    /// The verdict as it stands: the one of the read-only check, or after a finished control
    /// test what that test showed. The result view and the report both take it from here.
    fn assessment(&self) -> Option<Assessment> {
        let Phase::Result(_, claim) = &self.phase else {
            return None;
        };
        Some(match &self.test {
            Test::Done(record) => after_test(claim, record),
            _ => claim.clone(),
        })
    }

    /// The report file's text: the scanner's report plus `app`, with the Bluetooth address
    /// removed. `None` without a result.
    #[must_use]
    pub fn report_json(&self) -> Option<String> {
        let Phase::Result(done, _) = &self.phase else {
            return None;
        };
        let assessment = self.assessment()?;
        let mut report = done.report.clone();
        let redacted = privacy::redact(&mut report);
        let file = AppReport {
            report,
            app: AppSection {
                verdict: assessment.verdict.name(),
                verdict_reason: assessment.reason,
                notes: assessment.notes,
                packet_limit: PACKET_LOG_LIMIT,
                packets_dropped: done.packets_dropped,
                redacted,
                control_test: self.control_test().cloned(),
            },
        };
        let mut json = serde_json::to_string_pretty(&file).ok()?;
        json.push('\n');
        Some(json)
    }

    /// "Export report" was pressed. `stamp` is the time for the file name
    /// (`YYYYMMDD-HHMMSS`).
    pub fn export(&mut self, stamp: &str) -> Option<Wish> {
        if self.export == Export::Writing || self.is_testing() {
            return None;
        }
        let contents = self.report_json()?;
        self.export = Export::Writing;
        Some(Wish::Export {
            file_name: format!("fennecpace-check-{stamp}.json"),
            contents,
        })
    }

    /// The platform wrote the file, or could not.
    pub fn exported(&mut self, result: Result<String, String>) {
        if self.export == Export::Writing {
            self.export = match result {
                Ok(message) => Export::Done(message),
                Err(reason) => Export::Failed(reason),
            };
        }
    }

    /// The user cancelled the "Save as" dialog: nothing was written, nothing to show.
    pub fn export_cancelled(&mut self) {
        if self.export == Export::Writing {
            self.export = Export::No;
        }
    }

    // --- the view ---------------------------------------------------------------------------

    /// The view of the check. `enabled`: the feature's entry point is shown.
    #[must_use]
    pub fn view(&self, enabled: bool, units: Units) -> CheckView {
        let mut view = CheckView {
            enabled,
            open: self.is_open(),
            device_name: self.name.clone(),
            sim_profile: int(Profile::ALL
                .iter()
                .position(|p| *p == self.profile)
                .unwrap_or(0)),
            listen_s: int(LISTEN.as_secs()),
            contents: "The file holds what the treadmill reports (services, features, ranges), \
                       its advertised name, the data packets it sent while the check listened \
                       and during a control test (speed, incline, distance and, if the \
                       treadmill measures it, heart rate), the test's steps, this app's \
                       version and your operating system. The Bluetooth address and the \
                       serial number are removed."
                .to_owned(),
            ..CheckView::default()
        };
        match &self.phase {
            Phase::Closed => {}
            Phase::Connecting => view.stage = CheckStage::Connecting,
            Phase::Reading => view.stage = CheckStage::Reading,
            Phase::Listening { elapsed } => {
                view.stage = CheckStage::Listening;
                let done = (*elapsed).min(LISTEN);
                view.progress = int(done.as_millis() * 1000 / LISTEN.as_millis().max(1));
                view.seconds_left = int(LISTEN.saturating_sub(done).as_millis().div_ceil(1000));
            }
            Phase::Failed(reason) => {
                view.stage = CheckStage::Failed;
                view.failure.clone_from(reason);
            }
            Phase::Result(done, claim) => {
                view.stage = CheckStage::Result;
                let assessment = self.assessment().unwrap_or_else(|| claim.clone());
                let tested = matches!(self.test, Test::Done(_));
                result_view(&mut view, &done.facts, &assessment, tested, units);
            }
        }
        view.can_test = self.can_test();
        match &self.test {
            Test::Idle => {}
            Test::Connecting { .. } => view.stage = CheckStage::TestConnecting,
            Test::Confirm(plan) => {
                view.stage = CheckStage::TestConfirm;
                view.test_plan = plan_lines(plan, units);
            }
            Test::Running(script) => {
                view.stage = CheckStage::Testing;
                view.test_rows = script_rows(script, units);
                view.test_message = script_message(script);
                view.test_speed = script.belt.speed.unwrap_or(0);
                view.test_incline = script.belt.incline.unwrap_or(0);
                view.test_link_lost = !script.belt.link_ok;
                view.test_stopping = script.stop_asked;
            }
            Test::Done(record) => {
                view.test_done = true;
                view.test_rows = record.steps.iter().map(|s| done_row(s, units)).collect();
                view.test_summary = test_summary(record);
                view.test_message = ended_text(record.ended_by).to_owned();
            }
        }
        match &self.export {
            Export::No => {}
            Export::Writing => view.exporting = true,
            Export::Done(message) => {
                view.export_ok = true;
                view.export_message.clone_from(message);
            }
            Export::Failed(reason) => {
                view.export_message = format!("The report could not be written: {reason}");
            }
        }
        view
    }
}

fn speed_text(centi: i32, units: Units) -> String {
    speed_label(
        Speed::from_centi_kmh(u16::try_from(centi.max(0)).unwrap_or(u16::MAX)),
        units,
    )
}

fn incline_text(deci: i32) -> String {
    let clamped = deci.clamp(i32::from(i16::MIN), i32::from(i16::MAX));
    incline_label(Incline::from_deci_percent(
        i16::try_from(clamped).unwrap_or(0),
    ))
}

fn value_text(kind: Kind, value: i32, units: Units) -> String {
    match kind {
        Kind::Incline => incline_text(value),
        Kind::Start | Kind::Speed | Kind::Stop => speed_text(value, units),
    }
}

const fn yes_no(yes: bool) -> &'static str {
    if yes { "Yes" } else { "No" }
}

fn fact(key: &str, value: impl Into<String>) -> Fact {
    Fact {
        key: key.to_owned(),
        value: value.into(),
    }
}

/// A Treadmill Data field name of the report in plain words.
fn field_words(name: &str) -> String {
    name.replace('_', " ")
}

fn result_view(
    view: &mut CheckView,
    facts: &Facts,
    assessment: &Assessment,
    tested: bool,
    units: Units,
) {
    let (verdict, title) = match assessment.verdict {
        Verdict::Works => (CheckVerdict::Works, "Works with FennecPace"),
        Verdict::WorksPartly => (CheckVerdict::WorksPartly, "Works in part"),
        Verdict::ControlFailed => (
            CheckVerdict::ControlFailed,
            "Control did not work, live data only",
        ),
        Verdict::ShouldWork => (CheckVerdict::ShouldWork, "Should work with FennecPace"),
        Verdict::DataOnly => (CheckVerdict::DataOnly, "Live data only, no control"),
        Verdict::NotFtms => (CheckVerdict::NotFtms, "Not an FTMS treadmill"),
        Verdict::Unknown => (CheckVerdict::Unknown, "Could not tell"),
    };
    view.verdict = verdict;
    view.verdict_title = title.to_owned();
    view.verdict_text = if assessment.verdict == Verdict::ShouldWork && !tested {
        format!(
            "{} This is what the treadmill says about itself; the control test shows whether \
             it does it.",
            assessment.reason
        )
    } else {
        assessment.reason.clone()
    };
    view.notes.clone_from(&assessment.notes);
    if !facts.ftms_service {
        return;
    }
    let range = |low: String, high: String, step: String| format!("{low} to {high}, step {step}");
    view.facts = vec![
        fact(
            "Speed range",
            facts.speed_range.map_or_else(
                || "Not reported".to_owned(),
                |(low, high, step)| {
                    range(
                        speed_text(i32::from(low), units),
                        speed_text(i32::from(high), units),
                        speed_text(i32::from(step), units),
                    )
                },
            ),
        ),
        fact(
            "Incline range",
            facts.incline_range.map_or_else(
                || "Not reported".to_owned(),
                |(low, high, step)| {
                    range(
                        incline_text(i32::from(low)),
                        incline_text(i32::from(high)),
                        incline_text(i32::from(step)),
                    )
                },
            ),
        ),
        fact(
            "Says it takes speed targets",
            if facts.feature_known {
                yes_no(facts.claims_speed)
            } else {
                "Unknown"
            },
        ),
        fact(
            "Says it takes incline targets",
            if facts.feature_known {
                yes_no(facts.claims_incline)
            } else {
                "Unknown"
            },
        ),
        fact("Control point", yes_no(facts.control_point)),
        fact(
            "Live data",
            if facts.data_packets == 0 {
                "None received".to_owned()
            } else {
                format!(
                    "{} packets in {} s",
                    facts.data_packets,
                    facts.listened_ms.div_ceil(1000)
                )
            },
        ),
        fact(
            "Live values seen",
            if facts.live_fields.is_empty() {
                "None".to_owned()
            } else {
                facts
                    .live_fields
                    .iter()
                    .map(|f| field_words(f))
                    .collect::<Vec<_>>()
                    .join(", ")
            },
        ),
    ];
}

fn plan_lines(plan: &Plan, units: Units) -> Vec<String> {
    let mut lines = vec!["The belt starts.".to_owned()];
    if let (Some(bounds), Some(up)) = (plan.speed, plan.speed_up()) {
        lines.push(format!(
            "Speed goes to {}, up to {} and back.",
            speed_text(bounds.low, units),
            speed_text(up, units)
        ));
    } else {
        lines.push("Speed is not changed: this treadmill takes no speed targets.".to_owned());
    }
    if let Some(bounds) = plan.incline {
        lines.push(format!(
            "Incline moves by {} and back.",
            incline_text(bump(INCLINE_STEP, bounds.step))
        ));
    }
    lines.push("The belt stops.".to_owned());
    lines
}

fn response_words(response: &str) -> &str {
    match response {
        "accepted" => "accepted",
        "skipped" => "skipped",
        "console" => "done on the console",
        "timeout" => "no answer",
        "not_sent" => "not sent",
        "interrupted" => "interrupted",
        "op_code_not_supported" => "not supported",
        "invalid_parameter" => "value refused",
        "operation_failed" => "failed on the treadmill",
        "control_not_permitted" => "control not permitted",
        "write_failed" => "write failed",
        "unknown_result" => "unknown answer",
        "link_lost" => "link lost",
        "control_lost" => "control taken away",
        other => other,
    }
}

fn action_of(name: &str) -> Option<Move> {
    [
        Move::Start,
        Move::SpeedMinimum,
        Move::SpeedUp,
        Move::SpeedBack,
        Move::InclineUp,
        Move::InclineBack,
        Move::Stop,
    ]
    .into_iter()
    .find(|a| a.name() == name)
}

fn done_row(step: &TestStep, units: Units) -> TestRow {
    let action = action_of(step.action);
    let kind = action.map_or(Kind::Stop, Move::kind);
    let mut parts = Vec::new();
    if let Some(asked) = step.asked_raw {
        parts.push(format!("asked {}", value_text(kind, asked, units)));
    }
    if let Some(sent) = step.sent_raw.filter(|s| Some(*s) != step.asked_raw) {
        parts.push(format!("sent {}", value_text(kind, sent, units)));
    }
    parts.push(response_words(step.response).to_owned());
    if let Some(measured) = step.measured_raw {
        parts.push(format!("measured {}", value_text(kind, measured, units)));
    }
    if let Some(note) = &step.note {
        parts.push(note.clone());
    }
    let mark = match (step.response, step.reached) {
        ("accepted", Some(false)) => StepMark::Warning,
        ("accepted", _) => StepMark::Ok,
        ("skipped" | "console", _) => StepMark::Skipped,
        _ => StepMark::Failed,
    };
    TestRow {
        title: action.map_or(step.action, Move::title).to_owned(),
        detail: parts.join(" · "),
        mark,
    }
}

fn script_rows(script: &Script, units: Units) -> Vec<TestRow> {
    let mut rows: Vec<TestRow> = script.steps.iter().map(|s| done_row(s, units)).collect();
    if let Some(current) = &script.current {
        let kind = current.action.kind();
        let detail = match (current.asked, current.accepted_at) {
            (Some(asked), None) => format!("asking for {}", value_text(kind, asked, units)),
            (Some(asked), Some(_)) => format!(
                "accepted {}, waiting for the belt to get there",
                value_text(kind, asked, units)
            ),
            (None, _) => "in progress".to_owned(),
        };
        rows.push(TestRow {
            title: current.action.title().to_owned(),
            detail,
            mark: StepMark::Current,
        });
    }
    if script.ending.is_none() {
        let from = script.at + usize::from(script.current.is_some());
        for action in script.actions.iter().skip(from) {
            rows.push(TestRow {
                title: action.title().to_owned(),
                detail: String::new(),
                mark: StepMark::Pending,
            });
        }
    }
    rows
}

fn script_message(script: &Script) -> String {
    let starting = script
        .current
        .as_ref()
        .is_some_and(|c| c.action == Move::Start);
    if !script.belt.link_ok {
        "The link dropped. Stop the belt on the console or pull the safety key. The stop is \
         sent as soon as the link is back."
            .to_owned()
    } else if script.stop_on_console && script.stop_asked {
        "This treadmill cannot be stopped from the app. Press Stop on the console.".to_owned()
    } else if let Some(reason) = script.ending {
        format!("{} Stopping the belt.", ended_text(reason))
    } else if starting && script.start_on_console {
        "This treadmill cannot be started from the app. Press Start on the console.".to_owned()
    } else if starting {
        "Starting the belt. If it does not move, press Start on the console.".to_owned()
    } else {
        "Stay next to the treadmill. Hold Stop at any time.".to_owned()
    }
}

fn ended_text(ended_by: &str) -> &'static str {
    ended_words(ended_by)
}

fn outcome_words(outcome: &str) -> &'static str {
    match outcome {
        "worked" => "Worked",
        "failed" => "Did not work",
        "not_supported" => "Not supported",
        _ => "Not tested",
    }
}

fn test_summary(record: &ControlTest) -> Vec<Fact> {
    vec![
        fact("Speed control", outcome_words(record.speed_control)),
        fact("Incline control", outcome_words(record.incline_control)),
        fact(
            "Stop from the app",
            if record.stop == "not_supported" {
                "Console only"
            } else {
                outcome_words(record.stop)
            },
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(low: i32, high: i32, step: i32) -> Bounds {
        Bounds { low, high, step }
    }

    #[test]
    fn bump_rounds_up_to_whole_increments() {
        assert_eq!(bump(50, 10), 50);
        assert_eq!(bump(50, 30), 60);
        assert_eq!(bump(50, 100), 100);
        assert_eq!(bump(10, 5), 10);
        // A zero or negative increment counts as 1.
        assert_eq!(bump(50, 0), 50);
        assert_eq!(bump(50, -3), 50);
        assert_eq!(bump(i32::MAX, 7), i32::MAX - i32::MAX % 7);
    }

    #[test]
    fn speed_up_stays_inside_the_bounds() {
        let plan = Plan {
            speed: Some(bounds(100, 2000, 10)),
            incline: None,
        };
        assert_eq!(plan.speed_up(), Some(150));
        let narrow = Plan {
            speed: Some(bounds(100, 120, 10)),
            incline: None,
        };
        assert_eq!(narrow.speed_up(), Some(120), "clamped to the highest");
        let none = Plan {
            speed: Some(bounds(100, 100, 10)),
            incline: None,
        };
        assert_eq!(none.speed_up(), Some(100), "no room: the step is skipped");
        assert_eq!(Plan::default().speed_up(), None);
    }

    #[test]
    fn script_lists_only_the_axes_it_may_write() {
        let both = Script::new(Plan {
            speed: Some(bounds(100, 1200, 10)),
            incline: Some(bounds(0, 100, 5)),
        });
        assert_eq!(both.actions.len(), 7);
        let none = Script::new(Plan::default());
        assert_eq!(none.actions, [Move::Start, Move::Stop]);
        assert_eq!(none.outcome(Kind::Speed, "speed_up"), "not_supported");
        assert_eq!(none.stop_outcome(), "not_tested");
    }

    #[test]
    fn profile_changes_only_while_closed_and_only_to_a_known_one() {
        let mut check = Check::default();
        assert_eq!(check.set_profile(0), None, "already full control");
        assert_eq!(check.set_profile(3), None, "one past the last");
        assert_eq!(check.set_profile(-1), None);
        assert_eq!(
            check.set_profile(2),
            Some(Wish::SimProfile(Profile::DataOnly))
        );
        assert!(check.start(DeviceId::Simulator, "Sim".to_owned()).is_some());
        assert_eq!(check.set_profile(1), None, "not while a check is open");
        assert_eq!(check.profile(), Profile::DataOnly);
    }

    #[test]
    fn nothing_to_export_without_a_result() {
        let mut check = Check::default();
        assert_eq!(check.export("20260101-000000"), None);
        assert_eq!(check.report_json(), None);
        let _ = check.start(DeviceId::Simulator, "Sim".to_owned());
        assert_eq!(check.export("20260101-000000"), None);
    }
}
