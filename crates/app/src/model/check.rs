//! "Check my treadmill" (feature `machine-check`): the state of the test of a treadmill
//! and the report file. No Slint, no clock, no I/O, and no way to the belt.
//!
//! # Reading
//!
//! The driver connects the device on a link of its own and runs the scanner's read-only
//! inspection (`fennecpace_scan::inspect::inspect_read_only`): GATT table, every readable
//! value, then listening for [`LISTEN`]. Nothing is written to the machine. The model only
//! follows the stages for the progress display and keeps the result.
//!
//! # The control test
//!
//! It follows the reading if the treadmill has a control point, and moves the belt, so the user
//! is asked first; declined, the result of the reading stands. This module holds the *script*
//! ([`extended`]) only: which step is due, what it waits for, and what it recorded. It cannot
//! send anything. It hands the model an [`Ask`]; the model passes each one to the belt
//! controller as the same intent a run screen control sends, during an ordinary free run, so the
//! caps, the ramp, the write gate and Stop apply exactly as in any run. What comes back reaches
//! the script as [`BeltEvent`]s and as the [`Belt`] snapshot.
//!
//! A lost link or Stop from the user ends the test with a stop. If no command moves the belt, or
//! control is refused while it stands, the user starts it on the console, with nobody on it.
//! The test also finds out what works best with this treadmill ([`super::steering`]).
//!
//! # The report
//!
//! [`Check::export`] builds the file: the scanner's report plus the key `app` (verdict, the
//! control test with its steps and packets). The Bluetooth address is removed first
//! (`fennecpace_scan::privacy`). Each packet log is bounded by
//! `fennecpace_scan::inspect::PACKET_LOG_LIMIT`.

use std::time::Duration;

use fennecpace_core::units::{Incline, Speed};
use fennecpace_ftms::codec::control_point::{OpCode, Response, ResultCode};
use fennecpace_ftms::session::CommandOutcome;
use fennecpace_ftms::uuid;
use fennecpace_scan::inspect::{PACKET_LOG_LIMIT, PacketLog, Stage as InspectStage};
use fennecpace_scan::names::hex;
use fennecpace_scan::privacy;
use fennecpace_scan::report::{
    AppReport, AppSection, ControlFindings, ControlTest, Exchange, Report, STEP_LOG_LIMIT, Sample,
    TestStep,
};
use fennecpace_scan::sim::Profile;
use fennecpace_scan::verdict::{Assessment, Facts, Verdict, after_test, assess, ended_words};

use super::fields::{incline_label, speed_label};
use super::miles;
use super::steering::{self, ControlFacts, Habits, StartWay};
use super::types::{DeviceId, Units};
use super::view::{CheckStage, CheckVerdict, CheckView, ConsoleAsk, Fact, StepMark, TestRow, int};

mod extended;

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

/// How long the run of a test stays open for the belt to stand after the last Stop was confirmed.
/// After it the user is told to stop the belt on the console.
const STOP_HOLD: Duration = Duration::from_secs(20);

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
    /// Pause the belt.
    Pause,
    /// Ask for control.
    Control,
    /// Go to this speed in small steps with this time between the commands.
    Pace {
        /// ms from the answer to one command to the next.
        ms: u16,
        /// 0.01 km/h.
        goal: i32,
    },
    /// Reset the treadmill. The belt controller sends it to a standing belt only.
    Reset,
    /// Stop the belt and go on with the test.
    Halt,
    /// Close the run: the belt was seen standing.
    Finish,
    /// Stop, as the Stop button does. The test is over with it.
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
    /// Pausing the belt.
    Pause,
    /// Asking for control.
    Control,
    /// A reset.
    Reset,
    /// The time between commands, in ms.
    Spacing,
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
    /// The app may command the machine: it holds control, or the user has allowed it for a
    /// machine that refuses control.
    pub in_control: bool,
    /// The machine gives control to the app.
    pub granted: bool,
    /// The machine answered the last request for control with a refusal.
    pub refused: bool,
    /// Control is missing and being asked for.
    pub asking_control: bool,
    /// The connect of the device failed or was given up.
    pub link_idle: bool,
    /// The belt runs.
    pub running: bool,
    /// The machine has said that the belt stands.
    pub standing: bool,
    /// A Stop is being carried out.
    pub stopping: bool,
    /// The largest change of the speed in one command, 0.01 km/h.
    pub ramp_step: i32,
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

/// `wanted` rounded up to a whole number of `step`s; at least one step.
fn bump(wanted: i32, step: i32) -> i32 {
    let step = step.max(1);
    step.saturating_mul((wanted.saturating_add(step - 1) / step).max(1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Move {
    /// The last Stop. It ends the run.
    Stop,
    // After a refusal of control.
    ConsoleStart,
    Control,
    /// One of the sequences that may start the belt.
    StartTry(StartWay),
    /// Stop and wait until the belt stands, then go on.
    Halt,
    /// One small speed change although control was refused.
    TryAnyway,
    /// A few small speed changes with this many ms between them.
    Spacing(u16),
    SpeedPoint(i32),
    InclinePoint(i32),
    Pause,
    Resume,
    /// The Stop under test.
    StopBelt,
    Reset,
    ControlAgain,
    /// Closes the run of a belt that stands. Not a step of its own.
    Finish,
    /// A step that is not taken: its name in the report, and why.
    LeftOut(&'static str, &'static str),
}

/// What [`done_row`] calls a step of the report.
fn step_title(name: &str) -> Option<(&'static str, Kind)> {
    const ALL: [Move; 19] = [
        Move::Stop,
        Move::ConsoleStart,
        Move::Control,
        Move::StartTry(StartWay::Start),
        Move::StartTry(StartWay::StartThenSpeed),
        Move::StartTry(StartWay::Speed),
        Move::StartTry(StartWay::SpeedThenStart),
        Move::Halt,
        Move::TryAnyway,
        Move::Spacing(0),
        Move::SpeedPoint(0),
        Move::InclinePoint(0),
        Move::Pause,
        Move::Resume,
        Move::StopBelt,
        Move::Reset,
        Move::ControlAgain,
        Move::Finish,
        Move::LeftOut("", ""),
    ];
    ALL.iter()
        .find(|action| action.name() == name)
        .map(|action| (action.title(), action.kind()))
}

impl Move {
    const fn name(self) -> &'static str {
        match self {
            Self::Stop | Self::StopBelt => "stop",
            Self::ConsoleStart => "console_start",
            Self::Control => "control",
            Self::StartTry(StartWay::Unknown | StartWay::Start) => "start_alone",
            Self::StartTry(StartWay::StartThenSpeed) => "start_then_speed",
            Self::StartTry(StartWay::Speed) => "speed_only",
            Self::StartTry(StartWay::SpeedThenStart) => "speed_then_start",
            Self::Halt => "stop_between",
            Self::TryAnyway => "try_anyway",
            Self::Spacing(_) => "spacing",
            Self::SpeedPoint(_) => "speed_point",
            Self::InclinePoint(_) => "incline_point",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Reset => "reset",
            Self::ControlAgain => "control_again",
            Self::Finish => "finish",
            Self::LeftOut(name, _) => name,
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Stop | Self::StopBelt => "Stop the belt",
            Self::ConsoleStart => "Start on the console",
            Self::Control => "Ask for control, belt running",
            Self::StartTry(StartWay::Unknown | StartWay::Start) => "Start the belt",
            Self::StartTry(StartWay::StartThenSpeed) => "Start, then lowest speed",
            Self::StartTry(StartWay::Speed) => "Lowest speed only",
            Self::StartTry(StartWay::SpeedThenStart) => "Lowest speed, then Start",
            Self::Halt => "Stop before the next step",
            Self::TryAnyway => "One speed change without control",
            Self::Spacing(_) => "Four small speed changes",
            Self::SpeedPoint(_) => "Speed",
            Self::InclinePoint(_) => "Incline",
            Self::Pause => "Pause",
            Self::Resume => "Resume",
            Self::Reset => "Reset, belt standing",
            Self::ControlAgain => "Ask for control again",
            Self::Finish => "Finish",
            Self::LeftOut(..) => "Left out",
        }
    }

    const fn kind(self) -> Kind {
        match self {
            Self::Stop | Self::StopBelt | Self::Halt => Kind::Stop,
            Self::ConsoleStart | Self::StartTry(_) | Self::Resume => Kind::Start,
            Self::Control | Self::ControlAgain | Self::Finish | Self::LeftOut(..) => Kind::Control,
            Self::TryAnyway | Self::SpeedPoint(_) => Kind::Speed,
            Self::Spacing(_) => Kind::Spacing,
            Self::InclinePoint(_) => Kind::Incline,
            Self::Pause => Kind::Pause,
            Self::Reset => Kind::Reset,
        }
    }

    const fn unit(self) -> Option<&'static str> {
        match self.kind() {
            Kind::Speed => Some("0.01 km/h"),
            Kind::Incline => Some("0.1 %"),
            Kind::Spacing => Some("ms"),
            Kind::Start | Kind::Stop | Kind::Pause | Kind::Control | Kind::Reset => None,
        }
    }

    /// Whether what the belt controller says about `kind` is about this step.
    fn hears(self, kind: Kind) -> bool {
        self.kind() == kind || (self.kind() == Kind::Spacing && kind == Kind::Speed)
    }

    /// Whether the step only makes sense while the app may command the machine.
    const fn needs_control(self) -> bool {
        !matches!(
            self,
            Self::ConsoleStart
                | Self::Control
                | Self::Halt
                | Self::StopBelt
                | Self::TryAnyway
                | Self::Reset
                | Self::ControlAgain
                | Self::Finish
                | Self::LeftOut(..)
        )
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
    /// Where the step wants the belt or the deck, if the controller has not said yet.
    goal: Option<i32>,
    /// The measured value when the step began.
    from: Option<i32>,
    /// The last answer of the machine: op code and result.
    answer: Option<(u8, &'static str)>,
    outcome: Option<&'static str>,
    exchange: Vec<Exchange>,
    samples: Vec<Sample>,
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
    /// Why the test is ending early; the stop is under way.
    ending: Option<&'static str>,
    /// A Stop was asked for, by the script or by the user.
    stop_asked: bool,
    machine_stopped: bool,
    stop_on_console: bool,
    /// The last belt snapshot, for the display.
    belt: Belt,
    /// How the belt controller is to treat the machine during the test. `None`: as in
    /// a run.
    habits: Option<Habits>,
    findings: ControlFacts,
    /// "Try anyway" is on screen since then.
    question_since: Option<Duration>,
    /// Points in a row that were not reached.
    misses: u8,
    /// The belt stands, the run is being closed.
    finishing: bool,
}

impl Script {
    /// The test. `belt` is the belt as the test begins. `console`: control was refused with the
    /// belt standing, so the user starts it.
    fn new(plan: Plan, belt: &Belt, console: bool) -> Self {
        Self {
            actions: extended::moves(&plan, belt, console),
            plan,
            at: 0,
            clock: Duration::ZERO,
            log: PacketLog::new(PACKET_LOG_LIMIT),
            steps: Vec::new(),
            current: None,
            ending: None,
            stop_asked: false,
            machine_stopped: false,
            stop_on_console: false,
            belt: Belt::default(),
            habits: Some(extended::first_habits()),
            findings: ControlFacts::default(),
            question_since: None,
            misses: 0,
            finishing: false,
        }
    }

    fn ms(&self) -> u64 {
        u64::try_from(self.clock.as_millis()).unwrap_or(u64::MAX)
    }

    fn measured(&self, kind: Kind) -> Option<i32> {
        match kind {
            Kind::Incline => self.belt.incline,
            Kind::Start | Kind::Speed | Kind::Stop | Kind::Pause => self.belt.speed,
            Kind::Control | Kind::Reset | Kind::Spacing => None,
        }
    }

    /// Notes what the machine reports, for the step in progress: each change, and one a second.
    fn sample(&mut self) {
        let sample = Sample {
            t_ms: self.ms(),
            speed_raw: self.belt.speed,
            incline_raw: self.belt.incline,
        };
        if let Some(current) = &mut self.current {
            let due = current.samples.last().is_none_or(|last| {
                (last.speed_raw, last.incline_raw) != (sample.speed_raw, sample.incline_raw)
                    || sample.t_ms.saturating_sub(last.t_ms) >= 1000
            });
            if due && current.samples.len() < STEP_LOG_LIMIT {
                current.samples.push(sample);
            }
        }
    }

    /// Notes a control point value the app wrote.
    fn sent(&mut self, value: &[u8]) {
        self.exchanged("app", written_name(value), None, value);
    }

    /// Notes a control point value the machine sent.
    fn answered_with(&mut self, value: &[u8]) {
        let (op, result) = match Response::decode(value) {
            Ok(response) => (response.request_op_code, result_name(response.result)),
            Err(_) => (value.get(1).copied().unwrap_or(u8::MAX), "unknown_result"),
        };
        if let Some(current) = &mut self.current {
            current.answer = Some((op, result));
        }
        self.exchanged("treadmill", op_name(op), Some(result), value);
    }

    fn exchanged(
        &mut self,
        from: &'static str,
        procedure: &'static str,
        result: Option<&'static str>,
        value: &[u8],
    ) {
        let t_ms = self.ms();
        if let Some(current) = &mut self.current
            && current.exchange.len() < STEP_LOG_LIMIT
        {
            current.exchange.push(Exchange {
                t_ms,
                from,
                procedure,
                result,
                raw_hex: hex(value),
            });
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
            .filter(|note| !note.is_empty())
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
            outcome: current.outcome,
            exchange: current.exchange,
            samples: current.samples,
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
            goal: None,
            from: self.measured(match action.kind() {
                Kind::Spacing => Kind::Speed,
                kind => kind,
            }),
            answer: None,
            outcome: None,
            exchange: Vec::new(),
            samples: Vec::new(),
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
        self.question_since = None;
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
            // Other ways to start the belt are tried first, then the user is asked.
            BeltEvent::StartOnConsole => {}
            BeltEvent::Resolved { kind, sent } => {
                if let Some(current) = &mut self.current
                    && current.action.hears(*kind)
                {
                    current.sent = Some(*sent);
                }
            }
            BeltEvent::Failed { kind, response } => {
                if let Some(current) = &mut self.current
                    && current.action.hears(*kind)
                {
                    current.response = Some(response);
                }
            }
            BeltEvent::NotSent { kind, why } => {
                if let Some(current) = &mut self.current
                    && current.action.hears(*kind)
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
        if self.finishing {
            self.at = self.actions.len();
            return;
        }
        if let Some(current) = &self.current {
            if current.action == Move::Stop {
                let response = match current.response {
                    Some(failed) => failed,
                    None if self.machine_stopped => "accepted",
                    None if self.stop_on_console => "console",
                    None => "not_sent",
                };
                let mut note = (response == "not_sent")
                    .then(|| "The run ended without a Stop being confirmed.".to_owned());
                // Confirmed is not enough: the belt has to stand.
                let stands = self.belt.speed.map(|speed| speed == 0);
                if stands == Some(false) {
                    note = Some("The belt still moves. Stop it on the console.".to_owned());
                }
                self.close(response, stands, note);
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

    /// The step in progress or the next one.
    fn action(&self) -> Option<Move> {
        self.current
            .as_ref()
            .map(|c| c.action)
            .or_else(|| self.actions.get(self.at).copied())
    }

    /// Moves the script on. Returns what to ask the belt controller for, if anything.
    fn poll(&mut self, belt: &Belt) -> Option<Ask> {
        self.belt = *belt;
        self.sample();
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
        if self.finishing {
            return None;
        }
        if let Some(since) = self.question_since {
            // Nothing is sent while the user decides. Too long, or somebody stopped the belt:
            // that is a no.
            if !belt.running || self.clock.saturating_sub(since) >= extended::QUESTION_BUDGET {
                return self.answer(false);
            }
            return None;
        }
        let needs_control = self.action().is_some_and(Move::needs_control);
        if needs_control && !belt.in_control && !belt.asking_control {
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
            if action == Move::Stop {
                self.open(action, None);
                self.stop_asked = true;
                return Some(Ask::Stop);
            }
            let asked = match action {
                Move::Spacing(ms) => Some(i32::from(ms)),
                _ => None,
            };
            self.open(action, asked);
            match self.begin_more(action, belt) {
                Ok(ask) => return ask,
                Err(why) => {
                    self.close("skipped", None, Some(why));
                    self.at += 1;
                }
            }
        }
    }

    /// Looks at the step in progress.
    fn progress(&mut self, belt: &Belt) -> Option<Ask> {
        let action = self.current.as_ref()?.action;
        self.progress_more(action, belt)
    }

    /// An axis works if the belt or the deck got to
    /// one of the points. The rows say which points it did not get to.
    fn outcome_of_points(&self, kind: Kind) -> &'static str {
        let offered = match kind {
            Kind::Speed => self.plan.speed.is_some(),
            _ => self.plan.incline.is_some(),
        };
        if !offered {
            return "not_supported";
        }
        let name = if kind == Kind::Speed {
            "speed_point"
        } else {
            "incline_point"
        };
        let points: Vec<&TestStep> = self
            .steps
            .iter()
            .filter(|s| s.action == name && s.outcome.is_some())
            .collect();
        if points.iter().any(|s| s.reached == Some(true)) {
            "worked"
        } else if points.is_empty() {
            "not_tested"
        } else {
            "failed"
        }
    }

    fn stop_outcome(&self) -> &'static str {
        match self.steps.iter().find(|s| s.action == "stop") {
            None => "not_tested",
            Some(step) => match step.response {
                // Confirmed, and the belt was seen moving on.
                "accepted" if step.reached == Some(false) || step.outcome == Some("no_change") => {
                    "failed"
                }
                "accepted" => "worked",
                // Without control nothing shows whether the machine has a Stop for the app.
                "console" if matches!(self.ending, Some("control_lost" | "no_control")) => {
                    "not_tested"
                }
                "console" | "op_code_not_supported" => "not_supported",
                _ => "failed",
            },
        }
    }

    fn record(&self) -> ControlTest {
        ControlTest {
            kind: TEST_KIND,
            ended_by: self.ending.unwrap_or("completed"),
            speed_control: self.outcome_of_points(Kind::Speed),
            incline_control: self.outcome_of_points(Kind::Incline),
            stop: self.stop_outcome(),
            findings: ControlFindings {
                start: self.findings.start.map(steering::way_name),
                control_needs_running_belt: self.findings.needs_running_belt,
                pause: self.findings.pause,
                spacing_ms: self.findings.spacing_ms,
                obeys_despite_refusal: self.findings.obeys_despite_refusal,
            },
            steps: self.steps.clone(),
            packet_limit: self.log.limit(),
            packets_dropped: self.log.dropped(),
            packets: self.log.packets().to_vec(),
        }
    }
}

/// The procedure of a value written to the control point.
fn written_name(value: &[u8]) -> &'static str {
    let name = value.first().map_or("other", |op| op_name(*op));
    match (name, value.get(1)) {
        ("stop_or_pause", Some(1)) => "stop",
        ("stop_or_pause", Some(2)) => "pause",
        _ => name,
    }
}

fn op_name(op: u8) -> &'static str {
    match OpCode::try_from(op) {
        Ok(OpCode::RequestControl) => "request_control",
        Ok(OpCode::Reset) => "reset",
        Ok(OpCode::SetTargetSpeed) => "set_target_speed",
        Ok(OpCode::SetTargetInclination) => "set_target_inclination",
        Ok(OpCode::StartOrResume) => "start_or_resume",
        Ok(OpCode::StopOrPause) => "stop_or_pause",
        _ => "other",
    }
}

const fn result_name(result: ResultCode) -> &'static str {
    match result {
        ResultCode::Success => "accepted",
        ResultCode::OpCodeNotSupported => "op_code_not_supported",
        ResultCode::InvalidParameter => "invalid_parameter",
        ResultCode::OperationFailed => "operation_failed",
        ResultCode::ControlNotPermitted => "control_not_permitted",
        _ => "unknown_result",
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

/// The name of the test in the report. Older reports also have a "short" one.
const TEST_KIND: &str = "extended";

/// A control test that ended before its first step.
fn unstarted(ended_by: &'static str) -> ControlTest {
    ControlTest {
        kind: TEST_KIND,
        findings: ControlFindings::default(),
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
    /// Connected: the confirmation is on screen. Nothing that moves the belt was sent.
    Confirm(Box<Question>),
    /// The belt is under test.
    Running(Box<Script>),
    /// Over; the record is kept for the result and the report.
    Done(Box<ControlTest>),
}

/// What is asked before the belt moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Question {
    plan: Plan,
    /// The belt when the question was last updated.
    belt: Belt,
    /// Control was refused with the belt standing: the user will start it on the console.
    console: bool,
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
    /// What a test that just ended found out, until the model takes it.
    found: Option<ControlFacts>,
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
            found: None,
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

    /// The reading is done, or the test is wanted again: connect the device as for a run. The
    /// question before the belt moves follows.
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
        let Test::Confirm(shown) = &self.test else {
            return None;
        };
        let script = Script::new(shown.plan, &shown.belt, shown.console);
        self.test = Test::Running(Box::new(script));
        Some(Wish::OpenRun)
    }

    /// The user's answer to "Try anyway". Returns what to ask the belt controller for.
    pub fn answer_test(&mut self, yes: bool) -> Option<Wish> {
        let Test::Running(script) = &mut self.test else {
            return None;
        };
        script.answer(yes).map(Wish::Belt)
    }

    /// How the belt controller is to treat the machine right now, while the test runs.
    #[must_use]
    pub fn habits(&self) -> Option<Habits> {
        match &self.test {
            Test::Running(script) => script.habits,
            _ => None,
        }
    }

    /// Whether the run of the test stays open although the Stop was confirmed, because the belt
    /// still moves: the test looks whether it really stops.
    #[must_use]
    pub fn waits_for_standstill(&self) -> bool {
        let Test::Running(script) = &self.test else {
            return false;
        };
        script.belt.link_ok
            && script.current.as_ref().is_some_and(|c| {
                c.action == Move::Stop && script.clock.saturating_sub(c.began) < STOP_HOLD
            })
    }

    /// What the test that just ended found out, once. The machine it belongs to is not filled
    /// in: this module does not know it.
    pub const fn take_found(&mut self) -> Option<ControlFacts> {
        self.found.take()
    }

    /// A value was written to the control point.
    pub fn sent(&mut self, value: &[u8]) {
        if let Test::Running(script) = &mut self.test {
            script.sent(value);
        }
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
            if characteristic == uuid::expand(uuid::FITNESS_MACHINE_CONTROL_POINT) {
                script.answered_with(value);
            }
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
        // The test finds out about control by itself: a permission the user gave earlier does not
        // stand in for it. It goes on after a refusal: on a standing belt that says nothing
        // about a running one.
        let commands = belt.granted;
        let console = belt.refused;
        let disconnect = |wishes: &mut Vec<Wish>| {
            if let Some(device) = device.clone() {
                wishes.push(Wish::Disconnect(device));
            }
        };
        match &mut self.test {
            Test::Idle | Test::Done(_) => {}
            Test::Connecting { waited } => {
                if belt.link_ok && !belt.asking_control && (commands || console) {
                    self.test = Test::Confirm(Box::new(Question {
                        plan,
                        belt: *belt,
                        console: !commands,
                    }));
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
                if !belt.link_ok || !(commands || console || belt.asking_control) {
                    // The link or the control went away while the question was open.
                    self.test = Test::Done(Box::new(unstarted("could_not_connect")));
                    disconnect(&mut wishes);
                } else {
                    **shown = Question {
                        plan,
                        belt: *belt,
                        console: !commands,
                    };
                }
            }
            Test::Running(script) => {
                if let Some(ask) = script.poll(belt) {
                    wishes.push(Wish::Belt(ask));
                }
                if script.finished() {
                    // The link stays as after any run: a Stop that is still waiting for a
                    // dropped link can be carried out when it is back.
                    self.found = (!script.findings.is_empty()).then(|| script.findings.clone());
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
            contents: CONTENTS.to_owned(),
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
            Test::Confirm(shown) => {
                view.stage = CheckStage::TestConfirm;
                view.test_plan = plan_lines(shown, units);
            }
            Test::Running(script) => {
                view.stage = CheckStage::Testing;
                view.test_rows = script_rows(script, units);
                view.test_rows_note = rows_note(&view.test_rows);
                view.test_step_count = int(view.test_rows.len());
                view.test_step = int((script.steps.len() + 1).min(view.test_rows.len()));
                if let Some(row) = view.test_rows.iter().find(|r| r.mark == StepMark::Current) {
                    view.test_step_title.clone_from(&row.title);
                    view.test_step_detail.clone_from(&row.detail);
                }
                view.test_message = script_message(script);
                view.test_speed = script.belt.speed.unwrap_or(0);
                view.test_incline = script.belt.incline.unwrap_or(0);
                view.test_link_lost = !script.belt.link_ok;
                view.test_stopping = script.stop_asked;
                view.test_question = script.question_since.is_some();
                let waits = |action| script.current.as_ref().is_some_and(|c| c.action == action);
                let starting = waits(Move::ConsoleStart);
                let simulated = self.device == Some(DeviceId::Simulator);
                view.test_simulated = simulated;
                view.test_sim_start = simulated && starting;
                let stopping = script.stop_on_console
                    && (script.stop_asked || waits(Move::StopBelt) || waits(Move::Halt));
                // While the link is down the page says what to do.
                view.test_console = if !script.belt.link_ok {
                    ConsoleAsk::Nothing
                } else if stopping && !script.belt.standing {
                    ConsoleAsk::Stop
                } else if starting && !script.stop_asked && script.ending.is_none() {
                    ConsoleAsk::Start
                } else {
                    ConsoleAsk::Nothing
                };
                view.test_sim_stop = simulated
                    && !starting
                    && script.belt.speed.is_some_and(|speed| speed > 0)
                    && if script.stop_on_console {
                        script.stop_asked || waits(Move::StopBelt) || waits(Move::Halt)
                    } else {
                        waits(Move::Stop) && script.machine_stopped
                    };
            }
            Test::Done(record) => {
                view.test_done = true;
                view.test_rows = record.steps.iter().map(|s| done_row(s, units)).collect();
                view.test_rows_note = rows_note(&view.test_rows);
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
        Kind::Spacing if value % 1000 == 0 => format!("{} s apart", value / 1000),
        Kind::Spacing => format!("{value} ms apart"),
        _ => speed_text(value, units),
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
/// What the exported report holds, and what was taken out.
const CONTENTS: &str = "In the file:\n\
    • the treadmill's name and what it says it can do\n\
    • what it sent during the test: speed, incline, distance, and heart rate if it measures it\n\
    • each step of the test and its result\n\
    • the app's version and your operating system\n\n\
    Not in the file: the Bluetooth address and the serial number.";

/// The live values in plain words, the ones a runner looks for first. Several fields that are one
/// thing to the user share a word.
fn live_words(fields: &[String]) -> String {
    const WORDS: [(&str, &[&str]); 11] = [
        ("Speed", &["instantaneous_speed"]),
        ("incline", &["inclination", "ramp_angle_setting"]),
        ("distance", &["total_distance"]),
        ("time", &["elapsed_time"]),
        ("heart rate", &["heart_rate"]),
        (
            "energy",
            &["total_energy", "energy_per_hour", "energy_per_minute"],
        ),
        ("pace", &["instantaneous_pace", "average_pace"]),
        ("average speed", &["average_speed"]),
        (
            "climb",
            &["positive_elevation_gain", "negative_elevation_gain"],
        ),
        ("time left", &["remaining_time"]),
        ("power", &["power_output", "force_on_belt"]),
    ];
    let known = |field: &str| WORDS.iter().any(|(_, names)| names.contains(&field));
    let mut words: Vec<String> = WORDS
        .iter()
        .filter(|(_, names)| fields.iter().any(|f| names.contains(&f.as_str())))
        .map(|(word, _)| (*word).to_owned())
        .collect();
    words.extend(
        fields
            .iter()
            .filter(|f| !known(f))
            .map(|f| f.replace('_', " ")),
    );
    if words.is_empty() {
        "None".to_owned()
    } else {
        words.join(", ")
    }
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
    // The treadmill's own unit, whatever the app displays: its step would be rounded otherwise.
    let own_units = facts.speed_range.map(|(_, _, step)| {
        if miles::is_tenth_of_a_mile(step) {
            Units::Imperial
        } else {
            Units::Metric
        }
    });
    view.facts = vec![
        fact(
            "Treadmill counts in",
            match own_units {
                Some(Units::Imperial) => "mph",
                Some(Units::Metric) => "km/h",
                None => "Not reported",
            },
        ),
        fact(
            "Speed range",
            facts.speed_range.map_or_else(
                || "Not reported".to_owned(),
                |(low, high, step)| {
                    range(
                        speed_text(i32::from(low), units),
                        speed_text(i32::from(high), units),
                        speed_text(i32::from(step), own_units.unwrap_or(units)),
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
                    "Yes, {} updates in {} s",
                    facts.data_packets,
                    facts.listened_ms.div_ceil(1000)
                )
            },
        ),
        fact("It sends", live_words(&facts.live_fields)),
    ];
}

/// What the user has to do first when control was refused with the belt standing.
const CONSOLE_LINE: &str = "The treadmill refused control while the belt stands. When the test \
                            asks for it, start the belt on the console, with nobody on it.";

fn plan_lines(shown: &Question, units: Units) -> Vec<String> {
    let plan = &shown.plan;
    let mut lines = if shown.console {
        vec![CONSOLE_LINE.to_owned()]
    } else {
        vec![
            "The belt starts. If it does not move, up to three other ways to start it are tried."
                .to_owned(),
        ]
    };
    if let Some(top) = extended::speed_points(plan).into_iter().max() {
        lines.push(format!(
            "Speed goes up in steps to {} and back down, at your ramp.",
            speed_text(top, units)
        ));
    } else {
        lines.push("Speed is not changed.".to_owned());
    }
    if let Some(top) = extended::incline_points(plan, &shown.belt)
        .into_iter()
        .max()
    {
        lines.push(format!("Incline goes to {} and back.", incline_text(top)));
    }
    lines.push("The belt pauses, starts again and stops.".to_owned());
    lines.push("The treadmill is reset once the belt stands.".to_owned());
    lines.push("This takes a few minutes.".to_owned());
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

/// What the belt or the deck did, in plain words.
fn belt_words(outcome: &str) -> &str {
    match outcome {
        "reached" => "the belt did it",
        "late" => "the belt did it, slowly",
        "held" => "went to another value",
        "no_change" => "nothing changed",
        "refused" => "refused",
        other => other,
    }
}

fn done_row(step: &TestStep, units: Units) -> TestRow {
    let (title, kind) = step_title(step.action).unwrap_or((step.action, Kind::Stop));
    let mut parts = Vec::new();
    if let Some(asked) = step.asked_raw {
        parts.push(format!("asked {}", value_text(kind, asked, units)));
    }
    if let Some(sent) = step.sent_raw.filter(|s| Some(*s) != step.asked_raw) {
        parts.push(format!("sent {}", value_text(kind, sent, units)));
    }
    // The label says "Skipped" already; the note says why.
    if step.response != "skipped" || step.note.is_none() {
        parts.push(response_words(step.response).to_owned());
    }
    if let Some(outcome) = step.outcome {
        parts.push(belt_words(outcome).to_owned());
    }
    if let Some(measured) = step.measured_raw {
        parts.push(format!("measured {}", value_text(kind, measured, units)));
    }
    if let Some(note) = &step.note {
        parts.push(note.clone());
    }
    // One way to start the belt that does not work is a finding, not a failure.
    let tried = matches!(
        step.action,
        "start_alone" | "start_then_speed" | "speed_only" | "speed_then_start" | "spacing"
    );
    let mark = match (step.response, step.reached) {
        _ if tried && step.reached == Some(false) => StepMark::Warning,
        _ if step.outcome == Some("late") => StepMark::Warning,
        _ if step.outcome.is_some() => {
            if step.reached == Some(true) {
                StepMark::Ok
            } else {
                StepMark::Failed
            }
        }
        ("accepted", Some(false)) => StepMark::Warning,
        ("accepted", _) => StepMark::Ok,
        ("console", Some(true)) if step.action == "console_start" => StepMark::Ok,
        ("skipped" | "console", _) => StepMark::Skipped,
        _ => StepMark::Failed,
    };
    // A step that went as asked needs no more than its value. The report has the rest.
    let detail = if mark == StepMark::Ok {
        step.asked_raw
            .map(|asked| value_text(kind, asked, units))
            .unwrap_or_default()
    } else {
        parts.join(" · ")
    };
    TestRow {
        title: title.to_owned(),
        detail,
        mark,
    }
}

/// How the steps went, for the title line of their folded list: short, and the trouble first.
fn rows_note(rows: &[TestRow]) -> String {
    let count = |marks: &[StepMark]| rows.iter().filter(|r| marks.contains(&r.mark)).count();
    match count(&[StepMark::Warning, StepMark::Failed]) {
        0 => format!("{} done", count(&[StepMark::Ok])),
        trouble => format!("{trouble} did not work"),
    }
}

fn script_rows(script: &Script, units: Units) -> Vec<TestRow> {
    let mut rows: Vec<TestRow> = script.steps.iter().map(|s| done_row(s, units)).collect();
    if let Some(current) = &script.current {
        let kind = current.action.kind();
        let detail = match (current.asked, current.accepted_at) {
            (Some(asked), _) if kind == Kind::Spacing => value_text(kind, asked, units),
            (Some(asked), None) => format!("asking for {}", value_text(kind, asked, units)),
            (Some(asked), Some(_)) => format!(
                "{} accepted, waiting for the belt",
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
        for action in script
            .actions
            .iter()
            .skip(from)
            .filter(|action| !matches!(action, Move::Finish | Move::LeftOut(..)))
        {
            rows.push(TestRow {
                title: action.title().to_owned(),
                detail: match *action {
                    Move::SpeedPoint(value) | Move::InclinePoint(value) => {
                        value_text(action.kind(), value, units)
                    }
                    Move::Spacing(ms) => value_text(Kind::Spacing, i32::from(ms), units),
                    _ => String::new(),
                },
                mark: StepMark::Pending,
            });
        }
    }
    rows
}

fn script_message(script: &Script) -> String {
    let by_hand = script
        .current
        .as_ref()
        .is_some_and(|c| c.action == Move::ConsoleStart);
    let checking_stop = script
        .current
        .as_ref()
        .is_some_and(|c| matches!(c.action, Move::StopBelt | Move::Halt));
    if !script.belt.link_ok {
        "The link dropped. Stop the belt on the console or pull the safety key. The stop is \
         sent as soon as the link is back."
            .to_owned()
    } else if script.stop_on_console && (script.stop_asked || checking_stop) {
        "This treadmill cannot be stopped from the app. Press Stop on the console.".to_owned()
    } else if script.stop_asked && script.machine_stopped {
        "Stopping the belt. If it keeps moving, press Stop on the console.".to_owned()
    } else if let Some(reason) = script.ending {
        format!("{} Stopping the belt.", ended_text(reason))
    } else if script.question_since.is_some() {
        "The treadmill refuses control. You decide how to go on.".to_owned()
    } else if by_hand {
        "Make sure nobody is on the belt. Then press Start on the console.".to_owned()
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
    let mut summary = vec![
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
    ];
    let findings = ControlFacts {
        start: record.findings.start.and_then(steering::way_of),
        needs_running_belt: record.findings.control_needs_running_belt,
        pause: record.findings.pause,
        spacing_ms: record.findings.spacing_ms,
        ..ControlFacts::default()
    };
    summary.extend(
        steering::lines(&findings)
            .into_iter()
            .map(|(key, value)| fact(key, value)),
    );
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(low: i32, high: i32, step: i32) -> Bounds {
        Bounds { low, high, step }
    }

    #[test]
    fn live_values_are_named_in_plain_words_once_each() {
        let words = |fields: &[&str]| {
            live_words(&fields.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>())
        };
        assert_eq!(words(&[]), "None");
        assert_eq!(
            words(&[
                "elapsed_time",
                "inclination",
                "instantaneous_speed",
                "ramp_angle_setting",
                "total_distance",
            ]),
            "Speed, incline, distance, time"
        );
        // Anything without a word of its own is still named.
        assert_eq!(
            words(&["metabolic_equivalent", "heart_rate"]),
            "heart rate, metabolic equivalent"
        );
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
    fn script_lists_only_the_axes_it_may_write() {
        let writes = |plan| {
            let script = Script::new(plan, &Belt::default(), false);
            [Kind::Speed, Kind::Incline].map(|kind| {
                script
                    .actions
                    .iter()
                    .any(|a| a.kind() == kind && !matches!(a, Move::LeftOut(..)))
            })
        };
        let speed = Some(bounds(100, 1200, 10));
        let incline = Some(bounds(0, 100, 5));
        assert_eq!(writes(Plan { speed, incline }), [true, true]);
        assert_eq!(
            writes(Plan {
                speed: None,
                incline
            }),
            [false, true]
        );
        assert_eq!(writes(Plan::default()), [false, false]);
        let none = Script::new(Plan::default(), &Belt::default(), false);
        assert_eq!(none.outcome_of_points(Kind::Speed), "not_supported");
        assert_eq!(none.stop_outcome(), "not_tested");
    }

    #[test]
    fn profile_changes_only_while_closed_and_only_to_a_known_one() {
        let mut check = Check::default();
        assert_eq!(check.set_profile(0), None, "already full control");
        assert_eq!(
            check.set_profile(i32::try_from(Profile::ALL.len()).unwrap_or(-1)),
            None,
            "one past the last"
        );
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
